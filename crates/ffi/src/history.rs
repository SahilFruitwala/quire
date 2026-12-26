//! Undo and redo (D297).

use crate::{QuireDoc, QuireStatus, doc_mut, doc_ref, guard, out_ptr};

/// Record edits from now on so they can be undone, keeping at most
/// `max_steps` steps; the oldest are dropped. Edits made before the first
/// call can't be undone. Called again, it changes the limit and keeps the
/// newest steps; 0 turns undo off and forgets all steps.
///
/// Each editing call is one step; `quire_begin_edit` makes several one.
/// What a step replaced, redacted content included, stays in memory while
/// the step does. `quire_add_font` and signing are not steps, and warnings
/// are not undone. An invalid argument inside a group.
///
/// # Safety
/// `doc` is a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_enable_undo(doc: *mut QuireDoc, max_steps: u32) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        d.doc.enable_undo(max_steps as usize)
    })
}

/// Undo the last step. `*done` is false when there is none or undo is off.
/// An invalid argument inside a group.
///
/// # Safety
/// `doc` is a live handle; `done` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_undo(doc: *mut QuireDoc, done: *mut bool) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let done = unsafe { out_ptr(done, "done") }?;
        *done = false;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        *done = d.doc.undo()?;
        Ok(())
    })
}

/// Redo the step last undone. `*done` is false when there is none (a new
/// edit forgets the undone steps) or undo is off. An invalid argument
/// inside a group.
///
/// # Safety
/// `doc` is a live handle; `done` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_redo(doc: *mut QuireDoc, done: *mut bool) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let done = unsafe { out_ptr(done, "done") }?;
        *done = false;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        *done = d.doc.redo()?;
        Ok(())
    })
}

/// How many steps `quire_undo` and `quire_redo` can take, into `*undo` and
/// `*redo`.
///
/// # Safety
/// `doc` is a live handle; `undo` and `redo` are valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_undo_steps(
    doc: *const QuireDoc,
    undo: *mut usize,
    redo: *mut usize,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let undo = unsafe { out_ptr(undo, "undo") }?;
        *undo = 0;
        // SAFETY: per this function's contract.
        let redo = unsafe { out_ptr(redo, "redo") }?;
        *redo = 0;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        *undo = d.doc.undo_steps();
        *redo = d.doc.redo_steps();
        Ok(())
    })
}

/// Start a group of edits that undo as one step, until `quire_end_edit`.
/// An invalid argument when undo is off or a group is open.
///
/// # Safety
/// `doc` is a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_begin_edit(doc: *mut QuireDoc) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        d.doc.begin_edit()
    })
}

/// End the group `quire_begin_edit` started. With `keep`, its changes become
/// one step; without, they are reverted and leave no step, and what could be
/// redone before still can. An invalid argument when no group is open.
///
/// # Safety
/// `doc` is a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_end_edit(doc: *mut QuireDoc, keep: bool) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        d.doc.end_edit(keep)
    })
}
