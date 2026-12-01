#![no_main]
//! open → save (plain, compress, lossy images) → reopen: never panics, and anything saved must reopen
//! without xref reconstruction.
use libfuzzer_sys::fuzz_target;
use quire_pdf::{Document, ImageOptions, Limits, OpenOptions, SaveOptions};

fuzz_target!(|data: &[u8]| {
    let limits = Limits {
        max_stream_decoded: 1 << 20,
        max_total_decoded: 4 << 20,
        max_objects: 100_000,
        ..Limits::default()
    };
    let opts = OpenOptions { strict: false, limits, password: None, ..OpenOptions::default() };
    let Ok(doc) = Document::open(data.to_vec(), opts.clone()) else {
        return;
    };
    // Compress (D22) with object streams; plain saves in both xref modes;
    // lossy image recompression (D23), which decodes and re-encodes images.
    for (xref_stream, compress, images) in [
        (true, false, None),
        (false, false, None),
        (true, true, None),
        (true, true, Some(ImageOptions::default())),
    ] {
        let save = SaveOptions { xref_stream, compress, images, ..SaveOptions::default() };
        if let Ok(out) = doc.save(&save) {
            let back = Document::open(out, opts.clone())
                .unwrap_or_else(|e| panic!("saved output does not reopen: {e}"));
            assert!(!back.xref().reconstructed, "saved output needed reconstruction");
        }
    }
});
