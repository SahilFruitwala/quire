//! Quire PDF engine core.

/// Engine version string.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Returns true if `bytes` start with a PDF header (`%PDF-`), allowing up to
/// 1024 bytes of leading junk as real-world readers do.
pub fn looks_like_pdf(bytes: &[u8]) -> bool {
    let window = &bytes[..bytes.len().min(1024 + 5)];
    window.windows(5).any(|w| w == b"%PDF-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_header() {
        assert!(looks_like_pdf(b"%PDF-1.7\n"));
        assert!(looks_like_pdf(b"junk\r\n%PDF-2.0"));
        assert!(!looks_like_pdf(b"not a pdf"));
        assert!(!looks_like_pdf(b""));
    }
}
