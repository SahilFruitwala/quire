//! Data Matrix symbols (ISO/IEC 16022, ECC 200).
//!
//! `rxing`'s writer panics when the text doesn't fit the largest symbol,
//! which would abort where panics can't be caught. So its encoder, error
//! correction and module placement are called separately here, with a
//! symbol table the encoder can't run out of.

use rxing::datamatrix::encoder::{
    DefaultPlacement, SymbolInfo, SymbolInfoLookup, error_correction, high_level_encoder,
};

use super::create::Matrix;

/// Data codewords of each symbol size, smallest first (ISO/IEC 16022,
/// table 7).
const CAPACITIES: [u32; 30] = [
    3, 5, 5, 8, 10, 12, 16, 18, 22, 22, 30, 32, 36, 44, 49, 62, 86, 114, 144, 174, 204, 280, 368,
    456, 576, 696, 816, 1050, 1304, 1558,
];
/// The largest symbol's capacity.
const MAX_CODEWORDS: usize = 1558;
/// Sizes that don't exist, above the real ones, so that the encoder's
/// lookup succeeds for any text [`may_fit`] lets through (no character
/// takes more than four codewords). In steps, because it pads to the size
/// it picked.
const OVERFLOW: [u32; 4] = [2_048, 4_096, 8_192, 16_384];

/// Whether `text` could fit at all, by the least each character can take,
/// in sixths of a codeword: two digits share one, a macro's header and
/// trailer (9 characters) take one, and nothing else packs tighter than
/// three characters in two. This also bounds the work.
fn may_fit(text: &str) -> bool {
    let sixths: usize = text
        .chars()
        .map(|c| match c {
            '0'..='9' => 3,
            c if c.is_ascii() => 4,
            _ => 6,
        })
        .fold(0, usize::saturating_add);
    sixths <= MAX_CODEWORDS * 6 + 9 * 4
}

/// The symbol for `text`, or `None` if it doesn't fit or can't be encoded.
pub(super) fn encode(text: &str) -> Option<Matrix> {
    if !may_fit(text) {
        return None;
    }
    let table: Vec<SymbolInfo> = CAPACITIES
        .iter()
        .chain(&OVERFLOW)
        .map(|&capacity| SymbolInfo::new(false, capacity, 0, 0, 0, 1))
        .collect();
    let mut lookup = SymbolInfoLookup::new();
    lookup.overrideSymbolSet(&table);
    let data = high_level_encoder::encodeHighLevelSIL(text, Some(lookup)).ok()?;
    let count = data.chars().count();
    if count > MAX_CODEWORDS {
        return None;
    }
    let symbol = SymbolInfoLookup::new()
        .lookup(u32::try_from(count).ok()?)
        .ok()??;
    let codewords = error_correction::encodeECC200(&data, symbol).ok()?;
    let data_width = symbol.getSymbolDataWidth().ok()? as usize;
    let data_height = symbol.getSymbolDataHeight().ok()? as usize;
    let mut placement = DefaultPlacement::new(codewords, data_width, data_height);
    placement.place().ok()?;

    // A symbol is a grid of regions, each framed by one module: solid on
    // the left and bottom, alternating on the top and right.
    let (width, height) = (
        symbol.getSymbolWidth().ok()?,
        symbol.getSymbolHeight().ok()?,
    );
    let region = |outer: u32, data: usize| {
        let regions = (outer as usize).checked_sub(data)? / 2;
        data.checked_div(regions)
    };
    let (rw, rh) = (region(width, data_width)?, region(height, data_height)?);
    let (cw, ch) = (rw.checked_add(2)?, rh.checked_add(2)?);
    Some(Matrix::from_fn(width, height, |x, y| {
        let (x, y) = (x as usize, y as usize);
        let (lx, ly) = (x.checked_rem(cw)?, y.checked_rem(ch)?);
        Some(if lx == 0 || ly == rh.saturating_add(1) {
            true
        } else if ly == 0 {
            lx % 2 == 0
        } else if lx == rw.saturating_add(1) {
            ly % 2 == 1
        } else {
            let col = x.checked_div(cw)?.saturating_mul(rw);
            let row = y.checked_div(ch)?.saturating_mul(rh);
            placement.getBit(
                col.saturating_add(lx).saturating_sub(1),
                row.saturating_add(ly).saturating_sub(1),
            )
        })
    }))
}
