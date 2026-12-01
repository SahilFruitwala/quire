#![no_main]
//! Page tree + merge on fuzzed input: never panics; merged output saves and
//! reopens without reconstruction, with the expected page count.
use libfuzzer_sys::fuzz_target;
use quire_pdf::{Document, Limits, MergeInput, OpenOptions, SaveOptions, merge};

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
    let Ok(pages) = doc.pages() else { return };
    let n = pages.len();
    let reversed: Vec<usize> = (0..n).rev().collect();
    let inputs = [
        MergeInput { doc: &doc, pages: None },
        MergeInput { doc: &doc, pages: Some(&reversed) },
    ];
    let Ok(merged) = merge(&inputs) else { return };
    let Ok(out) = merged.save(&SaveOptions::default()) else { return };
    let back = Document::open(out, opts).unwrap_or_else(|e| panic!("merged output does not reopen: {e}"));
    assert!(!back.xref().reconstructed);
    assert_eq!(back.pages().map(|p| p.len()).ok(), Some(2 * n));
});
