//! Optional text shaper for the Quire WASM package (D273). It is a module of
//! its own so the core stays small (D68): the JS side registers it and the
//! core calls it for text that needs shaping. The function returns
//! `undefined` if it can't read the font.

use wasm_bindgen::prelude::*;

/// One paragraph shaped, broken into lines and written as content, laid out
/// as [`quire_pdf::Shaper`] describes; `max` is the widest a line may be, in
/// font units, and `size` the size in points.
#[wasm_bindgen]
pub fn shape(font: &[u8], index: u32, text: &str, max: f64, size: f64) -> Option<Vec<u8>> {
    quire_pdf::shaping::shape(font, index, text, max, size)
}
