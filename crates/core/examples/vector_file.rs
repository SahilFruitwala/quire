//! `vector_file <file.pdf> <out.svg|out.pdf> [pages]` — write page 1 (or
//! the given 1-based pages, e.g. `1-3,5`) as SVG or as a new PDF of plain
//! drawing commands (#144, #139; D152). SVG writes one file per page,
//! numbered after the first.
#![allow(clippy::indexing_slicing)]
use quire_pdf::render::VectorOptions;
use quire_pdf::{Document, OpenOptions, SaveOptions, parse_page_ranges};

fn main() -> quire_pdf::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 2 {
        eprintln!("usage: vector_file <file.pdf> <out.svg|out.pdf> [pages]");
        std::process::exit(2);
    }
    let doc = Document::open(
        std::fs::read(&a[0]).unwrap_or_default(),
        OpenOptions::default(),
    )?;
    let count = doc.page_tree()?.pages.len();
    let pages = match a.get(2) {
        Some(r) => parse_page_ranges(r, count)?,
        None => vec![0],
    };
    let opts = VectorOptions::default();
    if a[1].ends_with(".pdf") {
        let out = doc.pages_to_pdf(&pages, &opts)?;
        let bytes = out.save(&SaveOptions::default())?;
        std::fs::write(&a[1], &bytes).unwrap_or_else(|e| eprintln!("{e}"));
        println!("{} pages: {} bytes", pages.len(), bytes.len());
    } else {
        for (i, p) in pages.iter().enumerate() {
            let svg = doc.render_page_svg(*p, &opts)?;
            let name = if i == 0 {
                a[1].clone()
            } else {
                a[1].replace(".svg", &format!("-{}.svg", p.saturating_add(1)))
            };
            std::fs::write(&name, &svg).unwrap_or_else(|e| eprintln!("{e}"));
            println!("{name}: {} bytes", svg.len());
        }
    }
    Ok(())
}
