//! Barcodes: any text in any kind, a made barcode with damaged modules, and
//! arbitrary pixels. rxing's own panics are caught by the engine, so the hook
//! that would abort on them is replaced: only one that gets out is a failure.
#![no_main]

use libfuzzer_sys::fuzz_target;
use quire_pdf::{Barcode, BarcodeKind, BarcodeOptions, BarcodeReadOptions, read_barcodes};

/// `modules`, `scale` pixels each and in a white border, as gray pixels.
fn raster(modules: &[u8], width: usize, scale: usize, tall: usize) -> (Vec<u8>, u32, u32) {
    const BORDER: usize = 12;
    let rows = modules.len() / width;
    let (w, h) = (width * scale + 2 * BORDER, rows * tall + 2 * BORDER);
    let mut out = vec![255; w * h];
    for (i, _) in modules.iter().enumerate().filter(|(_, m)| **m != 0) {
        let (x, y) = (BORDER + i % width * scale, BORDER + i / width * tall);
        for row in y..y + tall {
            out[row * w + x..][..scale].fill(0);
        }
    }
    (out, w as u32, h as u32)
}

fn read(modules: &[u8], width: usize, scale: usize, tall: usize) {
    let (gray, w, h) = raster(modules, width, scale, tall);
    let found = read_barcodes(&gray, w, h, &BarcodeReadOptions::default()).expect("valid image");
    for barcode in found {
        let r = barcode.rect;
        assert!(r.x0 >= 0.0 && r.y0 >= 0.0 && r.x1 <= f64::from(w) && r.y1 <= f64::from(h));
    }
}

fuzz_target!(init: { std::panic::set_hook(Box::new(|_| {})) }, |data: &[u8]| {
    let [mode, a, b, rest @ ..] = data else {
        return;
    };
    let scale = usize::from(b % 4) + 1;
    if mode % 4 == 0 {
        // Eight modules a byte.
        let modules: Vec<u8> = rest
            .iter()
            .take(2_000)
            .flat_map(|byte| (0..8).map(move |bit| byte >> bit & 1))
            .collect();
        let width = usize::from(*a).clamp(1, modules.len().max(1));
        read(&modules[..modules.len() / width * width], width, scale, scale);
        return;
    }
    let kind = BarcodeKind::ALL[usize::from(*a) % BarcodeKind::ALL.len()];
    let (text, damage) = rest.split_at(if mode % 4 == 1 { rest.len() } else { rest.len() / 2 });
    let text = String::from_utf8_lossy(text);
    let Ok(barcode) = Barcode::new(kind, &text, &BarcodeOptions::default()) else {
        return;
    };
    let mut modules = barcode.modules();
    for pair in damage.chunks_exact(2) {
        let at = usize::from(u16::from_le_bytes([pair[0], pair[1]])) % modules.len();
        modules[at] ^= 1;
    }
    let tall = if kind.is_linear() { 40 } else { scale };
    if modules.len() <= 40_000 {
        read(&modules, barcode.width() as usize, scale, tall);
    }
});
