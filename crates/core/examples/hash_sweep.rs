//! `hash_sweep <scale> <pages> <file.pdf>...` — render the first `pages`
//! pages of each file and print a 64-bit FNV-1a hash of each page's pixels.
#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
use quire_pdf::{Document, OpenOptions, RenderOptions};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let mut o = RenderOptions::default();
    o.scale = a[0].parse().unwrap_or(1.0);
    let pages: usize = a[1].parse().unwrap_or(3);
    for f in &a[2..] {
        let Ok(doc) = Document::open(std::fs::read(f).unwrap_or_default(), OpenOptions::default())
        else {
            continue;
        };
        for p in 0..doc.pages().map_or(0, |v| v.len()).min(pages) {
            let h = match doc.render_page(p, &o) {
                Ok(r) => r.data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
                    (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
                }),
                Err(_) => 0,
            };
            println!("{f}:{p} {h:016x}");
        }
    }
}
