#![no_main]
//! Content parser, writer and state tracker (#93) must never panic, and
//! parse → write → parse must be stable when there are no inline images
//! (garbage inline-image data without a real `EI` is ambiguous).
use libfuzzer_sys::fuzz_target;
use quire_pdf::content::{Op, StateTracker, parse, write};
use quire_pdf::font::CMap;

fuzz_target!(|data: &[u8]| {
    // The same bytes as a CMap program (#94).
    let cmap = CMap::parse(data);
    let _ = cmap.codes(data);
    let ops = parse(data);
    let mut t = StateTracker::new();
    for op in &ops {
        t.apply(op);
    }
    let again = parse(&write(&ops));
    if !ops.iter().any(|o| matches!(o, Op::InlineImage(_))) {
        assert_eq!(ops, again);
    }
});
