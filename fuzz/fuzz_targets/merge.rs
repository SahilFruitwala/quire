#![no_main]
//! Page tree + merge on fuzzed input: never panics; merged output saves and
//! reopens without reconstruction, with the expected page count. Then the
//! input's pages are inserted into the merged document, and copied within
//! it, with a blank page (D119), and the result resized and imposed 2 × 2
//! (D121): the same holds.
use libfuzzer_sys::fuzz_target;
use quire_pdf::{Document, ImposeOptions, Limits, MergeInput, OpenOptions, Resize, SaveOptions, impose, merge};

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
    let Ok(mut merged) = merge(&inputs) else { return };
    let Ok(out) = merged.save(&SaveOptions::default()) else { return };
    let back = Document::open(out, opts.clone()).unwrap_or_else(|e| panic!("merged output does not reopen: {e}"));
    assert!(!back.xref().reconstructed);
    assert_eq!(back.pages().map(|p| p.len()).ok(), Some(2 * n));

    // Insert and copy pages (D119); each call adds its pages or fails.
    let mut count = 2 * n;
    if merged.insert_pages_from(n, &doc, &reversed).is_ok() {
        count += n;
    }
    if merged.copy_pages(0, &reversed).is_ok() {
        count += n;
    }
    if merged.insert_blank_page(count, None).is_ok() {
        count += 1;
    }
    assert_eq!(merged.pages().map(|p| p.len()).ok(), Some(count));
    let Ok(out) = merged.save(&SaveOptions::default()) else { return };
    let back = Document::open(out, opts.clone()).unwrap_or_else(|e| panic!("edited output does not reopen: {e}"));
    assert!(!back.xref().reconstructed);
    assert_eq!(back.pages().map(|p| p.len()).ok(), Some(count));

    // Resize and impose (D121): page counts hold and the output reopens.
    let all: Vec<usize> = (0..count).collect();
    let _ = merged.resize_pages(&all, Resize::Scale(0.5));
    let opts2 = ImposeOptions { cols: 2, rows: 2, ..ImposeOptions::default() };
    let Ok(sheets) = impose(&merged, None, &opts2) else { return };
    assert_eq!(sheets.pages().map(|p| p.len()).ok(), Some(count.div_ceil(4)));
    let Ok(out) = sheets.save(&SaveOptions::default()) else { return };
    let back = Document::open(out, opts).unwrap_or_else(|e| panic!("imposed output does not reopen: {e}"));
    assert!(!back.xref().reconstructed);
    assert_eq!(back.pages().map(|p| p.len()).ok(), Some(count.div_ceil(4)));
});
