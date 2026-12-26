//! Layers: optional content groups (D283).

use std::fmt::Write as _;

use quire_pdf::{Document, ObjId};

use crate::{
    QuireBuffer, QuireDoc, QuireStatus, Result, bad, doc_mut, doc_ref, guard, json_str, out_ptr,
};

/// The document's layers as a UTF-8 JSON array of `{"id": ..., "name":
/// ..., "visible": ..., "locked": ...}`, in `/OCProperties /OCGs` order.
/// `id` is the group's object number, `visible` its state in the default
/// configuration (not what `quire_set_render_layers` chose) and `locked`
/// whether viewers are asked not to let the reader switch it.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_layers_json(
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
        for (i, l) in d.doc.layers()?.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(s, "{{\"id\":{},\"name\":", l.id.num);
            json_str(&mut s, &l.name);
            let _ = write!(s, ",\"visible\":{},\"locked\":{}}}", l.visible, l.locked);
        }
        s.push(']');
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

/// Choose which layers every later render of this handle shows: pixels,
/// PNG, JPEG, PNM, PAM, CBZ, SVG and `quire_pages_to_pdf`. Layer `ids[i]`
/// (from `quire_layers_json`) is shown when `visible[i]` is true and hidden
/// when false; layers not named keep the document's default. A layer chosen on
/// turns off the other members of its radio button groups that aren't
/// named. Replaces the previous choice; `count` 0 goes back to the
/// defaults. The document isn't changed and nothing is saved:
/// `quire_set_default_layers` does that. An id that isn't a layer is an
/// invalid argument, and the previous choice then stays.
///
/// # Safety
/// `doc` is a live handle; `ids` and `visible` are each NULL (with `count`
/// 0) or valid for `count` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_set_render_layers(
    doc: *mut QuireDoc,
    ids: *const u32,
    visible: *const bool,
    count: usize,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        // SAFETY: per this function's contract.
        let choices = unsafe { choices(&d.doc, ids, visible, count) }?;
        d.layers = d.doc.layer_choices(&choices)?;
        Ok(())
    })
}

/// Change the default the document opens with (`/OCProperties /D`), for a
/// save to keep: layer `ids[i]` is shown when `visible[i]` is true. Radio
/// button groups apply as for `quire_set_render_layers`, and the layers
/// named leave the `/AS` entries for viewing, which would override them.
/// `count` 0 changes nothing. A choice made with `quire_set_render_layers`
/// stays in force over the new default.
///
/// # Safety
/// As `quire_set_render_layers`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_set_default_layers(
    doc: *mut QuireDoc,
    ids: *const u32,
    visible: *const bool,
    count: usize,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        // SAFETY: per this function's contract.
        let choices = unsafe { choices(&d.doc, ids, visible, count) }?;
        d.doc.set_default_layers(&choices)
    })
}

/// The C arrays as the engine's choices.
///
/// # Safety
/// `ids` and `visible` are each NULL or valid for `count` values.
unsafe fn choices(
    doc: &Document,
    ids: *const u32,
    visible: *const bool,
    count: usize,
) -> Result<Vec<(ObjId, bool)>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if ids.is_null() || visible.is_null() {
        return Err(bad("ids or visible is NULL"));
    }
    // SAFETY: non-null and valid for `count` values per the caller.
    let ids = unsafe { std::slice::from_raw_parts(ids, count) };
    // Read as bytes: a `bool` that is neither 0 nor 1 would be undefined.
    // SAFETY: as above; a `bool` is one byte.
    let visible = unsafe { std::slice::from_raw_parts(visible.cast::<u8>(), count) };
    let layers: std::collections::HashMap<u32, ObjId> =
        doc.layers()?.iter().map(|l| (l.id.num, l.id)).collect();
    ids.iter()
        .zip(visible)
        .map(|(&num, &on)| {
            let id = layers
                .get(&num)
                .ok_or_else(|| bad(&format!("object {num} is not a layer")))?;
            Ok((*id, on != 0))
        })
        .collect()
}
