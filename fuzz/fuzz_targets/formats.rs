#![no_main]
//! Comic book archives and images as documents (#143, D145): the input as
//! a ZIP, a TAR and an image, and as whatever `detect` says. No reader may
//! panic, and a document that opens must have pages, save, and reopen
//! strictly with the same page count.
use libfuzzer_sys::fuzz_target;
use quire_pdf::formats::{Format, detect, open_as};
use quire_pdf::{Document, Limits, OpenOptions, SaveOptions};

fuzz_target!(|data: &[u8]| {
    let limits = Limits { max_stream_decoded: 4 << 20, max_total_decoded: 16 << 20, ..Limits::default() };
    let opts = OpenOptions { limits, ..OpenOptions::default() };
    // Each reader on its own, so a file that looks like one format still
    // exercises the others; `detect` must not panic either.
    let _ = detect(data);
    for f in [Format::Zip, Format::Tar, Format::Image] {
        let Ok(doc) = open_as(data, f, opts.clone()) else { continue };
        let n = doc.pages().expect("pages").len();
        assert!(n > 0, "{f:?} opened with no pages");
        let saved = doc.save(&SaveOptions::default()).expect("save");
        let strict = OpenOptions { strict: true, ..OpenOptions::default() };
        let back = Document::open(saved, strict).expect("reopen strictly");
        assert_eq!(back.pages().expect("pages").len(), n);
    }
});
