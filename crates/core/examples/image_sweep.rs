//! Lossy-save sizes and times with and without a palette target (D137):
//! `cargo run --release --example image_sweep -- <files...>`
//!
//! Settings from the environment: `QUALITY` (75), `MIN_QUALITY` (30),
//! `MIN_SSIM` (thousandths, off), `DPI` (150), `PSNR` (tenths of a dB,
//! 400). One line per file: input bytes, then bytes and milliseconds
//! without and with the palette.
use quire_pdf::{Document, ImageOptions, OpenOptions, SaveOptions};

fn env(k: &str) -> Option<u32> {
    std::env::var(k).ok()?.parse().ok()
}

fn main() {
    let base = ImageOptions {
        quality: env("QUALITY").map_or(75, |v| v as u8),
        min_quality: env("MIN_QUALITY").map_or(30, |v| v as u8),
        min_ssim: env("MIN_SSIM").map(|v| v as u16),
        max_dpi: Some(env("DPI").unwrap_or(150)),
        ..ImageOptions::default()
    };
    let pal = ImageOptions {
        min_palette_psnr: Some(env("PSNR").map_or(400, |v| v as u16)),
        ..base.clone()
    };
    for path in std::env::args().skip(1) {
        let Ok(data) = std::fs::read(&path) else {
            continue;
        };
        let mut row = format!("{path} {}", data.len());
        for io in [&base, &pal] {
            // A fresh document per save: they share a decode budget (#209).
            let Ok(doc) = Document::open(data.clone(), OpenOptions::default()) else {
                break;
            };
            let t = std::time::Instant::now();
            let out = doc.save(&SaveOptions {
                compress: true,
                images: Some(io.clone()),
                ..SaveOptions::default()
            });
            let ms = t.elapsed().as_secs_f64() * 1e3;
            match out {
                Ok(b) => row.push_str(&format!(" {} {ms:.1}", b.len())),
                Err(_) => row.push_str(" ERR 0"),
            }
        }
        println!("{row}");
    }
}
