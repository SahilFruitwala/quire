#![no_main]
//! Placeholder target; replaced by parser targets as the parser lands.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = quire_pdf::looks_like_pdf(data);
});
