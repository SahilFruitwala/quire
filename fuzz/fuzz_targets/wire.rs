#![no_main]
//! The object API's binary form (#142, D143), two ways:
//!
//! - **Untrusted bytes:** `wire::decode` never panics or allocates past its
//!   input, and whatever it accepts encodes and decodes to the same object.
//! - **Documents:** every object of the input as a file encodes and decodes
//!   to itself within the document's nesting limit (streams as their
//!   dictionary), so the binding can always write back what it read.
use libfuzzer_sys::fuzz_target;
use quire_pdf::wire::{decode, decode_dict, encode};
use quire_pdf::{Document, Limits, Object, OpenOptions};

fuzz_target!(|data: &[u8]| {
    if let Ok(v) = decode(data, 64) {
        let mut out = Vec::new();
        encode(&v, &mut out);
        assert_eq!(decode(&out, 64).expect("re-decode"), v);
    }
    let limits = Limits { max_stream_decoded: 1 << 20, max_total_decoded: 4 << 20, max_objects: 100_000, ..Limits::default() };
    let opts = OpenOptions { strict: false, limits, password: None, ..OpenOptions::default() };
    let Ok(doc) = Document::open(data.to_vec(), opts) else { return };
    let depth = doc.limits().max_nesting_depth;
    for id in doc.object_ids().into_iter().take(500) {
        let Ok(obj) = doc.get(id) else { continue };
        let mut out = Vec::new();
        encode(obj, &mut out);
        match obj {
            Object::Stream(s) => {
                let body = out.get(1..).expect("tag");
                assert_eq!(decode_dict(body, depth).expect("stream dict"), s.dict);
            }
            _ => assert_eq!(&decode(&out, depth).expect("object"), obj),
        }
    }
});
