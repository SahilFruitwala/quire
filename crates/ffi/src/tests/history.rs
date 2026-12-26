//! Undo and redo C ABI tests (D297).

use super::*;

fn steps(doc: *const QuireDoc) -> (usize, usize) {
    let (mut undo, mut redo) = (9, 9);
    // SAFETY: live handle and out pointers.
    let s = unsafe { quire_undo_steps(doc, &raw mut undo, &raw mut redo) };
    assert_eq!(s, QuireStatus::Ok);
    (undo, redo)
}

fn undo(doc: *mut QuireDoc) -> bool {
    let mut done = false;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_undo(doc, &raw mut done) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    done
}

fn redo(doc: *mut QuireDoc) -> bool {
    let mut done = false;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_redo(doc, &raw mut done) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    done
}

fn delete_first_page(doc: *mut QuireDoc) {
    // SAFETY: live handle and one page number.
    let s = unsafe { quire_delete_pages(doc, [1].as_ptr(), 1) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
}

#[test]
fn each_call_is_a_step_and_a_group_is_one() {
    let doc = open(&fixture("classic.pdf"), None);
    // SAFETY: live handle throughout.
    unsafe {
        assert_eq!(quire_begin_edit(doc), QuireStatus::InvalidArgument);
        assert!(!undo(doc));
        assert_eq!(quire_enable_undo(doc, 10), QuireStatus::Ok);
        delete_first_page(doc);
        delete_first_page(doc);
        assert_eq!(steps(doc), (2, 0));
        assert!(undo(doc));
        assert_eq!((page_count(doc), steps(doc)), (2, (1, 1)));
        assert!(redo(doc));
        assert!(!redo(doc));
        assert!(undo(doc) && undo(doc) && !undo(doc));
        assert_eq!(page_count(doc), 3);
        assert_eq!(text(doc, 1).trim(), "Page 1");

        assert_eq!(quire_begin_edit(doc), QuireStatus::Ok);
        delete_first_page(doc);
        delete_first_page(doc);
        let mut done = true;
        assert_eq!(quire_undo(doc, &raw mut done), QuireStatus::InvalidArgument);
        assert!(!done);
        assert_eq!(quire_begin_edit(doc), QuireStatus::InvalidArgument);
        assert_eq!(quire_end_edit(doc, false), QuireStatus::Ok);
        // What could be redone still can.
        assert_eq!((page_count(doc), steps(doc)), (3, (0, 2)));
        assert_eq!(quire_end_edit(doc, true), QuireStatus::InvalidArgument);

        assert_eq!(quire_begin_edit(doc), QuireStatus::Ok);
        delete_first_page(doc);
        delete_first_page(doc);
        assert_eq!(quire_end_edit(doc, true), QuireStatus::Ok);
        assert_eq!(steps(doc), (1, 0));
        assert!(undo(doc));
        assert_eq!(page_count(doc), 3);

        assert_eq!(quire_enable_undo(doc, 0), QuireStatus::Ok);
        assert_eq!(steps(doc), (0, 0));
        quire_free(doc);
    }
}

#[test]
fn null_pointers_are_refused() {
    let doc = open(&fixture("classic.pdf"), None);
    let mut done = true;
    let mut n = 9;
    // SAFETY: NULL or live pointers, which the functions check.
    unsafe {
        let refused = [
            quire_enable_undo(ptr::null_mut(), 1),
            quire_undo(ptr::null_mut(), &raw mut done),
            quire_redo(doc, ptr::null_mut()),
            quire_undo_steps(doc, &raw mut n, ptr::null_mut()),
            quire_begin_edit(ptr::null_mut()),
            quire_end_edit(ptr::null_mut(), true),
        ];
        assert_eq!(refused, [QuireStatus::InvalidArgument; 6]);
        quire_free(doc);
    }
    assert!(!done);
    assert_eq!(n, 0);
}
