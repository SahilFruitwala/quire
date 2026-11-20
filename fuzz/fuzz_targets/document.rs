#![no_main]
//! Opening a document and resolving / decoding every object must never panic.
//! An outline read from it can always be written back (D59).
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
        let Ok(doc) = Document::open(data.to_vec(), OpenOptions { strict, limits: limits.clone(), password: Some("user".into()) }) else {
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
        if let Ok(mut outline) = doc.outline() {
            let mut doc = doc;
            outline.reverse();
            if let Err(e) = doc.set_outline(&outline) {
                panic!("outline read back is rejected: {e}");
            }
        }
    }
});
