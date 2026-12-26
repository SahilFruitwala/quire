#![no_main]
//! Opening a document and resolving / decoding every object must never panic.
//! An outline read from it can always be written back (D60), and every
//! link read with an id can be deleted (#130). Page labels read without
//! panicking, and ranges read can be written back (#131). Every
//! attachment listed can be asked for its bytes without panicking (#132).
//! Annotations read can be written back and deleted without panicking
//! (#135). What these edits did can be undone and redone (D297).
use libfuzzer_sys::fuzz_target;
use quire_pdf::{Document, Limits, Object, OpenOptions};

fuzz_target!(|data: &[u8]| {
    let limits = Limits {
        max_stream_decoded: 1 << 20,
        max_total_decoded: 4 << 20,
        max_objects: 100_000,
        ..Limits::default()
    };
    for strict in [false, true] {
        let Ok(doc) = Document::open(data.to_vec(), OpenOptions { strict, limits: limits.clone(), password: Some("user".into()), ..OpenOptions::default() }) else {
            continue;
        };
        for id in doc.object_ids() {
            if let Ok(obj) = doc.get(id) {
                let _ = doc.resolve(obj);
                if let Object::Stream(s) = obj {
                    let _ = doc.decoded(s);
                }
            }
        }
        if let Ok(list) = doc.attachments() {
            for a in list.iter().take(16) {
                let _ = doc.attachment_data(&a.source);
            }
        }
        let mut doc = doc;
        // Undone and redone below (D297).
        let _ = doc.enable_undo(8);
        if let Ok(list) = doc.annotations(0) {
            for a in list.iter().take(16) {
                if let Some(m) = &a.annotation {
                    let _ = doc.update_annotation(0, a.id, m);
                }
                let _ = doc.delete_annotation(0, a.id);
            }
        }
        doc.checkpoint();
        if doc.page_labels().is_ok() {
            let ranges = doc.page_label_ranges();
            if ranges.first().is_some_and(|r| r.start == 0)
                && let Err(e) = doc.set_page_labels(&ranges)
            {
                panic!("page labels read back are rejected: {e}");
            }
        }
        if let Ok(links) = doc.links(0) {
            for id in links.iter().filter_map(|l| l.id) {
                if let Err(e) = doc.delete_link(0, id) {
                    panic!("link read back can't be deleted: {e}");
                }
            }
        }
        if let Ok(mut outline) = doc.outline() {
            outline.reverse();
            if let Err(e) = doc.set_outline(&outline) {
                panic!("outline read back is rejected: {e}");
            }
        }
        while matches!(doc.undo(), Ok(true)) {}
        while matches!(doc.redo(), Ok(true)) {}
    }
});
