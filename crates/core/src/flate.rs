//! Capped Flate (zlib) decoding over `miniz_oxide` (research: flate-crate).
//!
//! Memory is bounded by `cap` plus one 32 KiB chunk whatever the input
//! claims, and truncated or corrupt input still yields partial output.

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

/// How decoding ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Complete,
    /// Input ended before the compressed stream did.
    Truncated,
    /// Invalid data or checksum mismatch; output is best-effort.
    Corrupt,
    /// More than `cap` bytes would be produced; output holds `cap` bytes.
    LimitExceeded,
}

const CHUNK: usize = 32 * 1024;

fn inflate_format(input: &[u8], format: DataFormat, cap: usize) -> (Vec<u8>, End) {
    let mut state = InflateState::new_boxed(format);
    let mut out = Vec::new();
    let mut chunk = vec![0u8; CHUNK];
    let mut rest = input;
    loop {
        let r = inflate(&mut state, rest, &mut chunk, MZFlush::None);
        rest = rest.get(r.bytes_consumed..).unwrap_or_default();

        let room = cap.saturating_sub(out.len());
        let written = chunk.get(..r.bytes_written).unwrap_or_default();
        if written.len() > room {
            out.extend_from_slice(written.get(..room).unwrap_or_default());
            return (out, End::LimitExceeded);
        }
        out.extend_from_slice(written);

        match r.status {
            Ok(MZStatus::StreamEnd) => return (out, End::Complete),
            Ok(_) if r.bytes_written == 0 && r.bytes_consumed == 0 => return (out, End::Truncated),
            Ok(_) => {}
            Err(MZError::Buf) => return (out, End::Truncated),
            Err(_) => return (out, End::Corrupt),
        }
    }
}

/// Inflate zlib data, falling back to raw deflate when the zlib header is
/// broken and nothing was produced (a known real-world deviation).
pub fn inflate_capped(input: &[u8], cap: usize) -> (Vec<u8>, End) {
    let (out, end) = inflate_format(input, DataFormat::Zlib, cap);
    if end == End::Corrupt && out.is_empty() {
        let (raw, raw_end) = inflate_format(input, DataFormat::Raw, cap);
        if !raw.is_empty() {
            return (raw, raw_end);
        }
    }
    (out, end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use miniz_oxide::deflate::{compress_to_vec, compress_to_vec_zlib};

    #[test]
    fn round_trip_and_cap() {
        let data = b"hello hello hello hello".repeat(100);
        let z = compress_to_vec_zlib(&data, 6);
        assert_eq!(
            inflate_capped(&z, usize::MAX),
            (data.clone(), End::Complete)
        );
        let (out, end) = inflate_capped(&z, 10);
        assert_eq!((out.len(), end), (10, End::LimitExceeded));
    }

    #[test]
    fn truncated_keeps_partial_output() {
        let data: Vec<u8> = (0..20_000u32).flat_map(|i| i.to_le_bytes()).collect();
        let z = compress_to_vec_zlib(&data, 6);
        let (out, end) = inflate_capped(&z[..z.len() / 2], usize::MAX);
        assert_eq!(end, End::Truncated);
        assert!(!out.is_empty() && data.starts_with(&out));
    }

    #[test]
    fn raw_deflate_fallback() {
        let raw = compress_to_vec(b"no zlib header here", 6);
        assert_eq!(inflate_capped(&raw, usize::MAX).0, b"no zlib header here");
    }
}
