//! `glyph_dump <in.pdf>`: per page, every shown glyph's origin and pen
//! position after it, as JSON lines `{"page":n,"g":[[x,y,nx,ny],...]}` (#94).
//! `tests/harness/glyphs.mjs` compares them with pdf.js text positions.
use quire_pdf::content::walk_page;
use quire_pdf::{Document, OpenOptions};

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: glyph_dump <in.pdf>");
        std::process::exit(2);
    };
    let data = std::fs::read(&path).unwrap_or_default();
    let Ok(doc) = Document::open(data, OpenOptions::default()) else {
        std::process::exit(1);
    };
    let Ok(pages) = doc.pages() else {
        std::process::exit(1);
    };
    for (n, page) in pages.iter().enumerate() {
        let mut g = Vec::new();
        let mut approx = false;
        let ok = walk_page(&doc, page, &mut |v| {
            if let Some(f) = v.font {
                approx |= f.approximate || f.vertical;
            }
            for b in v.glyphs {
                let [(x0, y0), (x1, y1), ..] = b.quad;
                let (ex, ey) = (b.origin.0 + x1 - x0, b.origin.1 + y1 - y0);
                g.push(format!(
                    "[{:.3},{:.3},{:.3},{:.3},{:.3},{:.3}]",
                    b.origin.0, b.origin.1, b.next.0, b.next.1, ex, ey
                ));
            }
        });
        if ok.is_ok() {
            println!(
                "{{\"page\":{},\"approx\":{},\"g\":[{}]}}",
                n.saturating_add(1),
                approx,
                g.join(",")
            );
        }
    }
}
