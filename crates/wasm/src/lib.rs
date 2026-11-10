//! WASM binding for the Quire PDF engine.

use wasm_bindgen::prelude::*;

/// Engine version string.
#[wasm_bindgen]
pub fn version() -> String {
    quire_pdf::version().to_string()
}

/// Returns true if `bytes` start with a PDF header.
#[wasm_bindgen(js_name = looksLikePdf)]
pub fn looks_like_pdf(bytes: &[u8]) -> bool {
    quire_pdf::looks_like_pdf(bytes)
}
