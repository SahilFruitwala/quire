//! `split_pages <in.pdf>` — one merge + save per page (the documented split); prints merge and save time.
#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
use std::time::Instant;

use quire_pdf::{Document, MergeInput, OpenOptions, SaveOptions, merge};

fn main() -> quire_pdf::Result<()> {
    let path = std::env::args().nth(1).unwrap_or_default();
    let data = std::fs::read(path).unwrap_or_default();
    let src = Document::open(data, OpenOptions::default())?;
    let n = src.page_tree()?.pages.len();
    let (mut tm, mut ts) = (0.0, 0.0);
    for i in 0..n {
        let t = Instant::now();
        let out = merge(&[MergeInput {
            doc: &src,
            pages: Some(&[i]),
        }])?;
        tm += t.elapsed().as_secs_f64();
        let t = Instant::now();
        let _ = out.save(&SaveOptions::default())?;
        ts += t.elapsed().as_secs_f64();
    }
    println!(
        "{n} pages: merge {:.0} ms, save {:.0} ms",
        tm * 1e3,
        ts * 1e3
    );
    Ok(())
}
