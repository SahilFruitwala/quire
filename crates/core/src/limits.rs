//! Resource limits (D10, D14). Always on; every field is configurable.

/// Resource limits applied while reading a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    pub max_file_size: u64,
    pub max_objects: u64,
    pub max_stream_decoded: u64,
    /// Bytes decoded across streams by one operation: a save (with its
    /// image work), a render or a text extraction. Each starts with the
    /// whole budget (D140).
    pub max_total_decoded: u64,
    /// Work done by one operation, in units of about a nanosecond of native
    /// time; a render adds `WORK_PER_PIXEL` (500) for each output pixel.
    /// A document's pages together may use 4 times this, plus 2,000 units
    /// for each byte of the file (and of stream data put in by edits), each
    /// page counted once, at its costliest operation.
    pub max_work: u64,
    /// Maximum nesting of arrays and dictionaries.
    pub max_nesting_depth: u32,
    /// Maximum chain of references followed while resolving.
    pub max_resolve_depth: u32,
    /// Maximum number of xref sections in a `/Prev` chain.
    pub max_xref_sections: u32,
    pub max_warnings_per_code: usize,
}

const MIB: u64 = 1024 * 1024;

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_file_size: 1024 * MIB,
            max_objects: 5_000_000,
            max_stream_decoded: 256 * MIB,
            max_total_decoded: 1024 * MIB,
            max_work: 8_000_000_000,
            max_nesting_depth: 256,
            max_resolve_depth: 64,
            max_xref_sections: 1024,
            max_warnings_per_code: 100,
        }
    }
}
