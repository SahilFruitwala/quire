#![no_main]
//! A file arriving in pieces: every range asked for is absent and supplying
//! it makes progress, and nothing panics (D292).
use libfuzzer_sys::fuzz_target;

include!("partial_body.rs");

fuzz_target!(|data: &[u8]| run(data));
