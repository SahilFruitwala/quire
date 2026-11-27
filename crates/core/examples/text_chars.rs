//! `text_chars <in.pdf> <page>`: one page's structured text (#126), one
//! line per text line with each character's x0..x1 and size. A debugging
//! aid for the layout steps.
use quire_pdf::{Document, OpenOptions, TextOptions};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(path), Some(page)) = (args.first(), args.get(1).and_then(|p| p.parse().ok())) else {
        eprintln!("usage: text_chars <in.pdf> <page>");
        std::process::exit(2);
    };
    let doc = Document::open(
        std::fs::read(path).unwrap_or_default(),
        OpenOptions::default(),
    )
    .unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    });
    let t = doc
        .page_text(page, &TextOptions::default())
        .unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(1)
        });
    for (bi, b) in t.blocks.iter().enumerate() {
        println!(
            "block {bi} [{:.1} {:.1} {:.1} {:.1}]",
            b.bbox.x0, b.bbox.y0, b.bbox.x1, b.bbox.y1
        );
        for l in &b.lines {
            let chars: Vec<String> = l
                .chars
                .iter()
                .map(|c| {
                    let x0 = c.quad.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
                    let x1 = c.quad.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
                    format!(
                        "{}{:?}@{x0:.1}-{x1:.1}/{:.1}",
                        if c.synthetic { "+" } else { "" },
                        c.c,
                        c.size
                    )
                })
                .collect();
            println!("  y={:.1} {}", l.bbox.y1, chars.join(" "));
        }
    }
}
