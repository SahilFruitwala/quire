//! What one operation may spend (`Limits::max_work`), so that a crafted page
//! ends in a `limit:work` error instead of running for minutes, and what a
//! document's pages may spend together, so that many such pages do too. A
//! unit is about a nanosecond of native time: each constant is roughly what
//! that thing costs, and they need not be exact.

/// Added to the limit for each output pixel of a render.
pub(crate) const WORK_PER_PIXEL: u64 = 500;
/// A document's pages together may use this many times `Limits::max_work`,
pub(crate) const FILE_OPERATIONS: u64 = 4;
/// and this much more for each byte of the file, as a large file may need.
pub(crate) const WORK_PER_BYTE: u64 = 2_000;
/// What is remembered of each page's work is counted in this many units.
pub(crate) const KEPT_UNIT: u64 = 1_024;
/// The units a page's count leaves out for each pixel of a render, which the
/// caller gets. Other pixels, of images and of vector output, excuse nothing:
/// the file alone says how many there are.
pub(crate) const EXCUSED_PER_PIXEL: u64 = 50;
/// One operator run by the renderer, and one seen by a content walk.
pub(crate) const OP: u64 = 60;
pub(crate) const WALK_OP: u64 = 100;
/// A form, pattern cell, Type 3 glyph or soft mask run.
pub(crate) const FORM: u64 = 2_000;
/// One glyph the renderer shows, apart from drawing it.
pub(crate) const GLYPH: u64 = 100;
/// One glyph of a content walk: what text extraction then makes of it.
pub(crate) const WALK_GLYPH: u64 = 1_000;

/// Decoding and parsing `len` bytes of content.
pub(crate) fn parsing(len: usize) -> u64 {
    (len as u64).saturating_mul(8)
}

/// [`WALK_GLYPH`] for `n` glyphs.
pub(crate) fn walk_glyphs(n: usize) -> u64 {
    (n as u64).saturating_mul(WALK_GLYPH)
}

/// `n` things costing `each`.
pub(crate) fn times(n: usize, each: u64) -> u64 {
    (n as u64).saturating_mul(each)
}

/// The units in `n` [`KEPT_UNIT`]s.
pub(crate) fn kept(n: usize) -> u64 {
    (n as u64).saturating_mul(KEPT_UNIT)
}
