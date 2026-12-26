//! Stands in for the `chrono` crate, through `[patch.crates-io]` (D298).
//!
//! rxing stamps each barcode it reads with the time, which Quire never
//! looks at, and depends on chrono for that alone. chrono is unmaintained
//! (RUSTSEC-2026-0543), and its clock panics on wasm without JavaScript glue.
//! Here the time is always 0. Nothing is taken from chrono's code. If a new
//! rxing calls more of chrono, the build fails.

/// The clock rxing asks.
pub struct Utc;

/// What the clock says.
pub struct Now;

impl Utc {
    pub fn now() -> Now {
        Now
    }
}

impl Now {
    pub fn timestamp_millis(&self) -> i64 {
        0
    }
}
