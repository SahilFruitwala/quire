#![no_main]
//! Xref loading (chain walk, xref streams, reconstruction) must never panic.
use libfuzzer_sys::fuzz_target;
use quire_pdf::{Diagnostics, Limits, xref};

fuzz_target!(|data: &[u8]| {
    let limits = Limits { max_stream_decoded: 1 << 20, max_objects: 100_000, ..Limits::default() };
    for strict in [false, true] {
        let _ = xref::load(data, &limits, &mut Diagnostics::new(strict, 8));
    }
});
