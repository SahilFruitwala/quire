//! Optional TrueType instructions for the Quire WASM package (D303). It is a
//! module of its own so the core stays small (D68): the JS side registers it,
//! and the core opens each TrueType font with a font program in it, then asks
//! for the glyphs it draws.

use quire_pdf::instructions::Placer;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    /// Milliseconds: `std` has no clock here.
    #[wasm_bindgen(js_namespace = performance, js_name = now)]
    fn now() -> f64;
}

/// The glyphs of one font as its instructions place them; see
/// `quire_pdf::instructions::Placer`. `free()` drops it.
#[wasm_bindgen]
pub struct FontPlacer(Placer);

/// The glyphs of `font`, a TrueType file, or `undefined` for a font that draws
/// right without its instructions.
#[wasm_bindgen]
pub fn open(font: &[u8]) -> Option<FontPlacer> {
    Placer::with_clock(font, now).map(FontPlacer)
}

#[wasm_bindgen]
impl FontPlacer {
    /// Glyph `gid` as a simple `glyf` entry without instructions, empty for no
    /// outline, or `undefined` to draw the outline the font stores.
    pub fn glyph(&self, gid: u16) -> Option<Vec<u8>> {
        self.0.glyph(gid)
    }
}
