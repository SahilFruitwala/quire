//! `split_bench <in.pdf> [iters] [compress]` — time open / split-by-10 /
//! extract-odd, phase by phase; `compress` saves with `compress: true`.
#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
use std::time::Instant;

use quire_pdf::{Document, MergeInput, OpenOptions, SaveOptions, merge};

fn main() -> quire_pdf::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let data = std::fs::read(&args[0]).unwrap_or_default();
    let iters: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(50);
    let save_opts = SaveOptions {
        compress: args.get(2).map(String::as_str) == Some("compress"),
        ..SaveOptions::default()
    };
    let (mut t_open, mut t_merge, mut t_save, mut t_ext) = (0.0, 0.0, 0.0, 0.0);
    for _ in 0..iters {
        let t = Instant::now();
        let src = Document::open(data.clone(), OpenOptions::default())?;
        let n = src.page_tree()?.pages.len();
        t_open += t.elapsed().as_secs_f64();
        let mut s = 0;
        while s < n {
            let sel: Vec<usize> = (s..(s + 10).min(n)).collect();
            let t = Instant::now();
            let out = merge(&[MergeInput {
                doc: &src,
                pages: Some(&sel),
            }])?;
            t_merge += t.elapsed().as_secs_f64();
            let t = Instant::now();
            let _ = out.save(&save_opts)?;
            t_save += t.elapsed().as_secs_f64();
            s += 10;
        }
        let odd: Vec<usize> = (0..n).step_by(2).collect();
        let t = Instant::now();
        let out = merge(&[MergeInput {
            doc: &src,
            pages: Some(&odd),
        }])?;
        let _ = out.save(&save_opts)?;
        t_ext += t.elapsed().as_secs_f64();
    }
    let ms = |x: f64| x * 1000.0 / f64::from(iters);
    println!(
        "open {:.2}ms  split-merge {:.2}ms  split-save {:.2}ms  extract {:.2}ms",
        ms(t_open),
        ms(t_merge),
        ms(t_save),
        ms(t_ext)
    );
    Ok(())
}
