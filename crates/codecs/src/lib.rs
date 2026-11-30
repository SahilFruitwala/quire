//! The optional codecs module (D68, D112): image decoders that the core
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
