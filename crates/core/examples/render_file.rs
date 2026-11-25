//! `render_file <file.pdf> <page> <scale> <out.png|out.jpg> [format]` —
//! render one page to a PNG or JPEG file (#123).
#![allow(clippy::indexing_slicing)]
use quire_pdf::{Document, OpenOptions, PixelFormat, RenderOptions};

fn main() -> quire_pdf::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 4 {
        eprintln!(
            "usage: render_file <file.pdf> <page> <scale> <out.png|out.jpg> [rgba|rgb|gray|graya]"
        );
        std::process::exit(2);
    }
    let doc = Document::open(
        std::fs::read(&a[0]).unwrap_or_default(),
        OpenOptions::default(),
    )?;
    let mut o = RenderOptions::default();
    o.scale = a[2].parse().unwrap_or(1.0);
    o.format = match a.get(4).map(String::as_str) {
        Some("rgb") => PixelFormat::Rgb,
        Some("gray") => PixelFormat::Gray,
        Some("graya") => PixelFormat::GrayAlpha,
        _ => PixelFormat::Rgba,
    };
    let p = doc.render_page(a[1].parse().unwrap_or(0), &o)?;
    let bytes = if a[3].ends_with(".png") {
        p.to_png()
    } else {
        p.to_jpeg(85)?
    };
    std::fs::write(&a[3], &bytes).unwrap_or_else(|e| eprintln!("{e}"));
    println!(
        "{}×{} {:?}: {} bytes",
        p.width,
        p.height,
        p.format,
        bytes.len()
    );
    Ok(())
}
