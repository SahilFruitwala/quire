#![no_main]
//! Content parser, writer and state tracker (#93) must never panic, and
//! written output must be stable (write → parse → write gives the same
//! bytes) when there are no inline images (garbage inline-image data
//! without a real `EI` is ambiguous).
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
    // Writing is stable: whole-valued reals are written without a point
    // (`0.0` → `0`, the same value), so compare written bytes, not types.
    let once = write(&ops);
    let again = write(&parse(&once));
    if !ops.iter().any(|o| matches!(o, Op::InlineImage(_))) {
        assert_eq!(once, again);
    }
});
