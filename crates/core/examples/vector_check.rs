//! `vector_check <files…>` — for page 1 of each file, compare Quire's
//! render of the page with its render of `pages_to_pdf` output (D152):
//! the share of pixels at 2× whose colour differs by more than 64 in any
//! channel, with sizes and the time of a 1× render, the SVG and the PDF.
//! Prints one line per file. With `SVG_OUT=<dir>` it also
//! writes page 1 as `<n>.svg` and Quire's 2× render as `<n>.png`, for
//! checking the SVG in a browser.
#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
use quire_pdf::render::VectorOptions;
use quire_pdf::{Document, OpenOptions, RenderOptions, SaveOptions};

fn main() {
    let mut ro = RenderOptions::default();
    ro.scale = 2.0;
    let svg_out = std::env::var("SVG_OUT").ok();
    for (n, f) in std::env::args().skip(1).enumerate() {
        let t = std::time::Instant::now();
        let r = (|| -> quire_pdf::Result<String> {
            let doc = Document::open(
                std::fs::read(&f).unwrap_or_default(),
                OpenOptions::default(),
            )?;
            let t0 = std::time::Instant::now();
            doc.render_page(0, &RenderOptions::default())?;
            let t_render = t0.elapsed().as_secs_f64() * 1e3;
            let t0 = std::time::Instant::now();
            let svg = doc.render_page_svg(0, &VectorOptions::default())?;
            let t_svg = t0.elapsed().as_secs_f64() * 1e3;
            let t0 = std::time::Instant::now();
            let one = doc.pages_to_pdf(&[0], &VectorOptions::default())?;
            let t_pdf = t0.elapsed().as_secs_f64() * 1e3;
            drop(one);
            let a = doc.render_page(0, &ro)?;
            if let Some(dir) = &svg_out {
                std::fs::write(format!("{dir}/{n}.svg"), &svg).unwrap_or_default();
                std::fs::write(format!("{dir}/{n}.png"), a.to_png()).unwrap_or_default();
            }
            let out = doc.pages_to_pdf(&[0], &VectorOptions::default())?;
            let bytes = out.save(&SaveOptions::default())?;
            let strict = OpenOptions {
                strict: true,
                ..OpenOptions::default()
            };
            let back = Document::open(bytes.clone(), strict)?;
            let b = back.render_page(0, &ro)?;
            if (a.width, a.height) != (b.width, b.height) {
                return Ok(format!(
                    "SIZE {}x{} vs {}x{}",
                    a.width, a.height, b.width, b.height
                ));
            }
            let mut bad = 0usize;
            for (p, q) in a.data.chunks(4).zip(b.data.chunks(4)) {
                if p.iter().zip(q).any(|(x, y)| x.abs_diff(*y) > 64) {
                    bad += 1;
                }
            }
            let px = (a.width as usize * a.height as usize).max(1);
            Ok(format!(
                "{:.3}% {} bytes (src {}) svg {} bytes; ms render {t_render:.2} svg {t_svg:.2} pdf {t_pdf:.2}",
                bad as f64 * 100.0 / px as f64,
                bytes.len(),
                doc.data().len(),
                svg.len()
            ))
        })();
        match r {
            Ok(s) => println!("{f}\t{s}\t{} ms", t.elapsed().as_millis()),
            Err(e) => println!("{f}\tERR {e}"),
        }
    }
}
