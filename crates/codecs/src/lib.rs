//! The optional codecs module (D68, D112, D113, D145): image decoders that the core
//! WASM package leaves out to stay within its size budget (D6). It shares
//! no memory with the core: encoded bytes come in, samples go out.

use wasm_bindgen::prelude::*;

/// Decode a JBIG2 embedded stream with its globals (empty when there are
/// none). The page as `[width u32 LE, height u32 LE]` then its rows (1 bit
/// per sample, 0 for black), or undefined when it can't be decoded.
#[wasm_bindgen]
pub fn jbig2(data: &[u8], globals: &[u8]) -> Option<Vec<u8>> {
    let img = quire_pdf::jbig2::decode(data, (!globals.is_empty()).then_some(globals))?;
    let mut out = Vec::with_capacity(img.data.len().saturating_add(8));
    out.extend(u32::try_from(img.width).ok()?.to_le_bytes());
    out.extend(u32::try_from(img.height).ok()?.to_le_bytes());
    out.extend(img.data);
    Some(out)
}

/// Decode JPEG 2000 data (a JP2 file or a bare codestream); `palette`
/// looks palette indices up in the image's own palette; `scale` (1, 2, 4
/// or 8, default 1) decodes at about 1/scale size where it can. The image
/// as `JpxImage::to_bytes` writes it, or undefined.
#[wasm_bindgen]
pub fn jpx(data: &[u8], palette: bool, scale: Option<u32>) -> Option<Vec<u8>> {
    let scale = usize::try_from(scale.unwrap_or(1).clamp(1, 8)).ok()?;
    quire_pdf::jpx::decode(data, &quire_pdf::JpxOptions { palette, scale })?.to_bytes()
}

/// Decode a WebP file (#143, D145): RGB, or RGBA when it has alpha; the
/// first frame of an animation. `max` caps the pixels' bytes. The image as
/// `JpxImage::to_bytes` writes it, or undefined.
#[wasm_bindgen]
pub fn webp(data: &[u8], max: f64) -> Option<Vec<u8>> {
    // Saturating: NaN and negatives are 0, which refuses every image.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let max = max as u64;
    let codecs = quire_pdf::Codecs::builtin();
    quire_pdf::codecs::decode_webp(&codecs, data, max)?.to_bytes()
}
