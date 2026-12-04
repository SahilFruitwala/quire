//! Form fields: read, fill, add, reset and flatten (#145, D156).

use std::ffi::c_char;
use std::fmt::Write as _;

use quire_pdf::{
    AnnotFlatten, FieldValue, FlattenOptions, NewField, NewFieldKind, Rect, TextAlign,
};

use crate::{
    QuireBuffer, QuireDoc, QuireStatus, Result, bad, doc_mut, doc_ref, guard, json_str, opt_str,
    out_ptr, page_index,
};

/// A list of `count` NUL-terminated UTF-8 strings; `None` when `list` is
/// NULL (which, where a function says so, means "all").
///
/// # Safety
/// `list` is NULL or valid for `count` reads of NULL-free string pointers.
pub(crate) unsafe fn str_list(
    list: *const *const c_char,
    count: usize,
    what: &str,
) -> Result<Option<Vec<String>>> {
    if list.is_null() {
        return if count == 0 {
            Ok(None)
        } else {
            Err(bad(&format!("{what} is NULL with a count")))
        };
    }
    // SAFETY: non-null, and the caller vouches for `count` pointers.
    let ptrs = unsafe { std::slice::from_raw_parts(list, count) };
    let mut out = Vec::with_capacity(count);
    for p in ptrs {
        // SAFETY: each entry is a NUL-terminated string per the contract.
        let s = unsafe { opt_str(*p, what) }?
            .ok_or_else(|| bad(&format!("{what} has a NULL entry")))?;
        out.push(s);
    }
    Ok(Some(out))
}

fn json_list(s: &mut String, v: &[String]) {
    s.push('[');
    for (i, x) in v.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        json_str(s, x);
    }
    s.push(']');
}

/// The form fields as a UTF-8 JSON array of `{"name", "kind", "value",
/// "options", "readOnly", "required"}` and `"maxLen"` when set, as the JS
/// `fields` gives them. `kind` is `"text"`, `"checkbox"`, `"radio"`,
/// `"button"`, `"combo"`, `"list"`, `"signature"` or `"unknown"`.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_fields_json(
    doc: *const QuireDoc,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let mut s = String::from("[");
        for (i, f) in d.doc.fields()?.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str("{\"name\":");
            json_str(&mut s, &f.name);
            s.push_str(",\"kind\":");
            json_str(&mut s, f.kind.as_str());
            s.push_str(",\"value\":");
            json_list(&mut s, &f.value);
            s.push_str(",\"options\":");
            json_list(&mut s, &f.options);
            let _ = write!(
                s,
                ",\"readOnly\":{},\"required\":{}",
                f.read_only, f.required
            );
            if let Some(m) = f.max_len {
                let _ = write!(s, ",\"maxLen\":{m}");
            }
            s.push('}');
        }
        s.push(']');
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

unsafe fn set_field(doc: *mut QuireDoc, name: *const c_char, value: FieldValue) -> Result<()> {
    // SAFETY: per the callers' contracts.
    let name = unsafe { opt_str(name, "name") }?.ok_or_else(|| bad("name is NULL"))?;
    // SAFETY: per the callers' contracts.
    let d = unsafe { doc_mut(doc) }?;
    d.doc.set_field(&name, value)?;
    Ok(())
}

/// Set a text field or combo box to `value`, select radio option
/// `value`, or select list option `value`, and regenerate its
/// appearance. Push buttons and signatures are `unsupported`.
///
/// # Safety
/// `doc` is a live handle; `name` and `value` are NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_set_field_text(
    doc: *mut QuireDoc,
    name: *const c_char,
    value: *const c_char,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let v = unsafe { opt_str(value, "value") }?.ok_or_else(|| bad("value is NULL"))?;
        // SAFETY: per this function's contract.
        unsafe { set_field(doc, name, FieldValue::Text(v)) }
    })
}

/// Check or uncheck a check box; `false` clears a radio group.
///
/// # Safety
/// `doc` is a live handle; `name` is a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_set_field_checked(
    doc: *mut QuireDoc,
    name: *const c_char,
    checked: bool,
) -> QuireStatus {
    // SAFETY: per this function's contract.
    guard(|| unsafe { set_field(doc, name, FieldValue::Checked(checked)) })
}

/// Select `count` options of a list box (several when it is
/// multi-select) or a combo box.
///
/// # Safety
/// `doc` is a live handle; `name` is a NUL-terminated string; `choices` is
/// valid for `count` string pointers (NULL only with `count` 0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_set_field_choices(
    doc: *mut QuireDoc,
    name: *const c_char,
    choices: *const *const c_char,
    count: usize,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let c = unsafe { str_list(choices, count, "choices") }?.unwrap_or_default();
        // SAFETY: per this function's contract.
        unsafe { set_field(doc, name, FieldValue::Choice(c)) }
    })
}

/// Reset the `count` fields in `names` to their defaults (`/DV`), or every
/// field when `names` is NULL; the number reset goes to `*reset` (which may
/// be NULL).
///
/// # Safety
/// `doc` is a live handle; `names` is NULL or valid for `count` string
/// pointers; `reset` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_reset_fields(
    doc: *mut QuireDoc,
    names: *const *const c_char,
    count: usize,
    reset: *mut u32,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let names = unsafe { str_list(names, count, "names") }?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        let n = d.doc.reset_fields(names.as_deref())?;
        // SAFETY: per this function's contract.
        if let Some(r) = unsafe { reset.as_mut() } {
            *r = u32::try_from(n).unwrap_or(u32::MAX);
        }
        Ok(())
    })
}

/// The form's calculation order (`/CO`) as a UTF-8 JSON array of field
/// names. No JavaScript is run.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_calculation_order_json(
    doc: *const QuireDoc,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let mut s = String::new();
        json_list(&mut s, &d.doc.calculation_order()?);
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

/// No other annotations are flattened (the default).
pub const QUIRE_FLATTEN_NO_ANNOTATIONS: u32 = 0;
/// Every other annotation is flattened too (links and pop-ups never are).
pub const QUIRE_FLATTEN_ALL_ANNOTATIONS: u32 = 1;
/// The annotations whose subtypes are listed.
pub const QUIRE_FLATTEN_ANNOTATION_SUBTYPES: u32 = 2;

/// Draw form widgets' appearances into the page content and remove the
/// widgets and fields: the `field_count` fields in `fields`, or all of
/// them when `fields` is NULL (a non-NULL list with count 0 flattens
/// none). `annotations` is a `QUIRE_FLATTEN_*` value; with
/// `QUIRE_FLATTEN_ANNOTATION_SUBTYPES`, `subtypes` lists them (`"Square"`,
/// `"Ink"`). The report goes to `*out` as UTF-8 JSON, as the JS `flatten`
/// returns it: `{"drawn", "removed", "annotations": {"drawn",
/// "removed"}}`, the top-level counts being widgets.
///
/// # Safety
/// `doc` is a live handle; `fields` and `subtypes` are NULL or valid for
/// their counts of string pointers; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_flatten(
    doc: *mut QuireDoc,
    fields: *const *const c_char,
    field_count: usize,
    annotations: u32,
    subtypes: *const *const c_char,
    subtype_count: usize,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        let mut opts = FlattenOptions::default();
        // SAFETY: per this function's contract.
        opts.fields = unsafe { str_list(fields, field_count, "fields") }?;
        // SAFETY: per this function's contract.
        let subtypes = unsafe { str_list(subtypes, subtype_count, "subtypes") }?;
        opts.annotations = match (annotations, subtypes) {
            (QUIRE_FLATTEN_NO_ANNOTATIONS, None) => AnnotFlatten::None,
            (QUIRE_FLATTEN_ALL_ANNOTATIONS, None) => AnnotFlatten::All,
            (QUIRE_FLATTEN_ANNOTATION_SUBTYPES, Some(s)) if !s.is_empty() => {
                AnnotFlatten::Subtypes(s)
            }
            (QUIRE_FLATTEN_ANNOTATION_SUBTYPES, _) => {
                return Err(bad("QUIRE_FLATTEN_ANNOTATION_SUBTYPES needs subtypes"));
            }
            (0 | 1, Some(_)) => return Err(bad("subtypes need QUIRE_FLATTEN_ANNOTATION_SUBTYPES")),
            _ => return Err(bad("annotations is a QUIRE_FLATTEN_* value")),
        };
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        let r = d.doc.flatten_with(&opts)?;
        let s = format!(
            "{{\"drawn\":{},\"removed\":{},\"annotations\":{{\"drawn\":{},\"removed\":{}}}}}",
            r.fields.drawn, r.fields.removed, r.annotations.drawn, r.annotations.removed
        );
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

/// A text field.
pub const QUIRE_FIELD_TEXT: u32 = 0;
/// A check box.
pub const QUIRE_FIELD_CHECKBOX: u32 = 1;
/// A radio group: one button per option.
pub const QUIRE_FIELD_RADIO: u32 = 2;
/// A combo box (drop-down).
pub const QUIRE_FIELD_COMBO: u32 = 3;
/// A list box.
pub const QUIRE_FIELD_LIST: u32 = 4;
/// A push button.
pub const QUIRE_FIELD_BUTTON: u32 = 5;
/// An empty signature field.
pub const QUIRE_FIELD_SIGNATURE: u32 = 6;

/// Text aligned left (the default).
pub const QUIRE_ALIGN_LEFT: u32 = 0;
/// Text centred.
pub const QUIRE_ALIGN_CENTER: u32 = 1;
/// Text aligned right.
pub const QUIRE_ALIGN_RIGHT: u32 = 2;

/// The default border: grey.
pub const QUIRE_BORDER_DEFAULT: u32 = 0;
/// No border.
pub const QUIRE_BORDER_NONE: u32 = 1;
/// `border_color`.
pub const QUIRE_BORDER_COLOR: u32 = 2;

/// A field for `quire_add_field`, as the JS `NewField`. Zeroed fields are
/// the JS defaults: a text field, auto-sized black text, a grey 1 pt
/// border, no background, aligned left. Rects are `x0 y0 x1 y1` in
/// displayed-page coordinates.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct QuireNewField {
    /// A `QUIRE_FIELD_*` value.
    pub kind: u32,
    /// Not empty, no `.`, and not an existing field's name.
    pub name: *const c_char,
    /// The widget rect (not used for a radio group).
    pub rect: [f64; 4],
    /// Text, combo value, the selected radio option, or a push button's
    /// caption; NULL for none.
    pub value: *const c_char,
    /// Combo and list choices, or a radio group's option names.
    pub options: *const *const c_char,
    pub option_count: usize,
    /// A radio group's button rects, 4 numbers per option.
    pub option_rects: *const f64,
    /// A list box's selected options.
    pub selected: *const *const c_char,
    pub selected_count: usize,
    /// A check box's state.
    pub checked: bool,
    pub multiline: bool,
    pub password: bool,
    /// 0 for no limit.
    pub max_length: u32,
    /// Spread `max_length` characters over equal cells.
    pub comb: bool,
    /// A combo box that accepts typed values.
    pub editable: bool,
    pub multi_select: bool,
    pub read_only: bool,
    pub required: bool,
    /// Points; 0 fits the text.
    pub font_size: f64,
    /// Text colour, RGB 0–1 (black when zeroed).
    pub color: [f64; 3],
    /// A `QUIRE_BORDER_*` value.
    pub border: u32,
    pub border_color: [f64; 3],
    /// 0 for the default, 1 pt.
    pub border_width: f64,
    pub has_background: bool,
    pub background_color: [f64; 3],
    /// A `QUIRE_ALIGN_*` value.
    pub align: u32,
    /// Shown on hover; NULL for none.
    pub tooltip: *const c_char,
}

unsafe fn new_field(f: &QuireNewField) -> Result<NewField> {
    // SAFETY: per quire_add_field's contract.
    let name = unsafe { opt_str(f.name, "name") }?.ok_or_else(|| bad("name is NULL"))?;
    // SAFETY: per quire_add_field's contract.
    let value = unsafe { opt_str(f.value, "value") }?;
    // SAFETY: per quire_add_field's contract.
    let options = unsafe { str_list(f.options, f.option_count, "options") }?.unwrap_or_default();
    // SAFETY: per quire_add_field's contract.
    let selected =
        unsafe { str_list(f.selected, f.selected_count, "selected") }?.unwrap_or_default();
    // SAFETY: per quire_add_field's contract.
    let tooltip = unsafe { opt_str(f.tooltip, "tooltip") }?;
    let only = |ok: bool, what: &str| if ok { Ok(()) } else { Err(bad(what)) };
    let k = f.kind;
    only(
        !(f.multiline || f.password || f.comb || f.max_length > 0) || k == QUIRE_FIELD_TEXT,
        "multiline, password, comb and max_length are for text fields",
    )?;
    only(
        !f.checked || k == QUIRE_FIELD_CHECKBOX,
        "checked is for check boxes",
    )?;
    only(
        !f.editable || k == QUIRE_FIELD_COMBO,
        "editable is for combo boxes",
    )?;
    only(
        !f.multi_select && f.selected_count == 0 || k == QUIRE_FIELD_LIST,
        "multi_select and selected are for list boxes",
    )?;
    only(
        f.option_rects.is_null() || k == QUIRE_FIELD_RADIO,
        "option_rects are for radio groups",
    )?;
    let rect = Rect::new(f.rect[0], f.rect[1], f.rect[2], f.rect[3]);
    let (kind, rect) = match k {
        QUIRE_FIELD_TEXT => (
            NewFieldKind::Text {
                value: value.unwrap_or_default(),
                multiline: f.multiline,
                password: f.password,
                max_len: (f.max_length > 0).then_some(f.max_length),
                comb: f.comb,
            },
            rect,
        ),
        QUIRE_FIELD_CHECKBOX => (NewFieldKind::Checkbox { checked: f.checked }, rect),
        QUIRE_FIELD_RADIO => {
            if options.is_empty() || f.option_rects.is_null() {
                return Err(bad("a radio group takes options and option_rects"));
            }
            // SAFETY: four numbers per option, per the contract.
            let nums = unsafe {
                std::slice::from_raw_parts(f.option_rects, options.len().saturating_mul(4))
            };
            let rects: Vec<Rect> = nums
                .as_chunks::<4>()
                .0
                .iter()
                .map(|[a, b, c, d]| Rect::new(*a, *b, *c, *d))
                .collect();
            let first = rects.first().copied().ok_or_else(|| bad("no options"))?;
            (
                NewFieldKind::Radio {
                    options: options.into_iter().zip(rects).collect(),
                    selected: value,
                },
                first,
            )
        }
        QUIRE_FIELD_COMBO => (
            NewFieldKind::ComboBox {
                options,
                value,
                editable: f.editable,
            },
            rect,
        ),
        QUIRE_FIELD_LIST => (
            NewFieldKind::ListBox {
                options,
                selected,
                multi: f.multi_select,
            },
            rect,
        ),
        QUIRE_FIELD_BUTTON => (
            NewFieldKind::PushButton {
                caption: value.unwrap_or_default(),
            },
            rect,
        ),
        QUIRE_FIELD_SIGNATURE => (NewFieldKind::Signature, rect),
        _ => return Err(bad("kind is a QUIRE_FIELD_* value")),
    };
    let mut nf = NewField::new(&name, kind, rect);
    nf.font_size = f.font_size;
    nf.color = f.color;
    nf.border_color = match f.border {
        QUIRE_BORDER_DEFAULT => nf.border_color,
        QUIRE_BORDER_NONE => None,
        QUIRE_BORDER_COLOR => Some(f.border_color),
        _ => return Err(bad("border is a QUIRE_BORDER_* value")),
    };
    if f.border_width != 0.0 {
        nf.border_width = f.border_width;
    }
    nf.background = f.has_background.then_some(f.background_color);
    nf.align = match f.align {
        QUIRE_ALIGN_LEFT => TextAlign::Left,
        QUIRE_ALIGN_CENTER => TextAlign::Center,
        QUIRE_ALIGN_RIGHT => TextAlign::Right,
        _ => return Err(bad("align is a QUIRE_ALIGN_* value")),
    };
    nf.read_only = f.read_only;
    nf.required = f.required;
    nf.tooltip = tooltip;
    Ok(nf)
}

/// Add a form field with generated appearances to page `page` (1-based).
///
/// # Safety
/// `doc` is a live handle; `field` points to a `QuireNewField` whose
/// pointers are NULL or valid as its fields describe.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_add_field(
    doc: *mut QuireDoc,
    page: u32,
    field: *const QuireNewField,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let f = unsafe { field.as_ref() }.ok_or_else(|| bad("field is NULL"))?;
        // SAFETY: per this function's contract.
        let nf = unsafe { new_field(f) }?;
        let page = page_index(page)?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        d.doc.add_field(page, &nf)?;
        Ok(())
    })
}
