#![no_main]
//! open → save (plain and compress) → reopen: never panics, and anything saved must reopen
//! without xref reconstruction.
use libfuzzer_sys::fuzz_target;
use quire_pdf::{Document, Limits, OpenOptions, SaveOptions};

fuzz_target!(|data: &[u8]| {
    let limits = Limits {
        max_stream_decoded: 1 << 20,
        max_total_decoded: 4 << 20,
        max_objects: 100_000,
        ..Limits::default()
    };
    let opts = OpenOptions { strict: false, limits, password: None };
    let Ok(doc) = Document::open(data.to_vec(), opts.clone()) else {
        return;
    };
    // Compress (D22) with object streams; plain saves in both xref modes.
    for (xref_stream, compress) in [(true, false), (false, false), (true, true)] {
        let save = SaveOptions { xref_stream, compress, ..SaveOptions::default() };
        if let Ok(out) = doc.save(&save) {
            let back = Document::open(out, opts.clone())
                .unwrap_or_else(|e| panic!("saved output does not reopen: {e}"));
            assert!(!back.xref().reconstructed, "saved output needed reconstruction");
        }
    }
});
