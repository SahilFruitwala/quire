//! `compress_bench <list-of-pdf-paths.txt> [iters] [level] [keep]` — total
//! time and size of a compress save (D22) at zlib `level` (default 6, D92)
//! over many files, against a plain save. `keep` keeps Flate streams as
//! they are (D93).
#![allow(clippy::arithmetic_side_effects)]
use std::time::Instant;

use quire_pdf::{Document, OpenOptions, SaveOptions};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let list = std::fs::read_to_string(args.first().map_or("", String::as_str)).unwrap_or_default();
    let iters: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(3);
    let level: u8 = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(quire_pdf::DEFAULT_COMPRESS_LEVEL);
    let files: Vec<Vec<u8>> = list.lines().filter_map(|p| std::fs::read(p).ok()).collect();
    let (mut t_plain, mut t_comp, mut s_in, mut s_plain, mut s_comp, mut n) =
        (0.0, 0.0, 0, 0, 0, 0);
    for data in &files {
        let Ok(doc) = Document::open(data.clone(), OpenOptions::default()) else {
            continue;
        };
        if doc.save(&SaveOptions::default()).is_err() {
            continue;
        }
        n += 1;
        s_in += data.len();
        let comp = SaveOptions {
            compress: true,
            compress_level: level,
            recompress_flate: args.get(3).map(String::as_str) != Some("keep"),
            ..SaveOptions::default()
        };
        for _ in 0..iters {
            let doc = Document::open(data.clone(), OpenOptions::default()).ok();
            let t = Instant::now();
            let a = doc
                .as_ref()
                .and_then(|d| d.save(&SaveOptions::default()).ok());
            t_plain += t.elapsed().as_secs_f64();
            let doc = Document::open(data.clone(), OpenOptions::default()).ok();
            let t = Instant::now();
            let b = doc.as_ref().and_then(|d| d.save(&comp).ok());
            t_comp += t.elapsed().as_secs_f64();
            if let (Some(a), Some(b)) = (a, b) {
                s_plain += a.len() / iters as usize;
                s_comp += b.len() / iters as usize;
            }
        }
    }
    let ms = |x: f64| x * 1000.0 / f64::from(iters);
    println!(
        "{n} files, input {s_in} B | plain save {:.1} ms, {s_plain} B | compress {:.1} ms, {s_comp} B ({:.2}% of input)",
        ms(t_plain),
        ms(t_comp),
        100.0 * s_comp as f64 / s_in as f64
    );
}
