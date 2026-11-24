//! `render_bench <scale> <iters> <file.pdf>[:page]...` — time cold open and
//! render of each page (median of `iters`), and the total.
#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
use std::time::Instant;

use quire_pdf::{Document, OpenOptions, RenderOptions};

fn main() -> quire_pdf::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let scale: f64 = args[0].parse().unwrap_or(0.25);
    let iters: usize = args[1].parse().unwrap_or(5);
    let mut opts = RenderOptions::default();
    opts.scale = scale;
    let mut total = 0.0;
    for spec in &args[2..] {
        let (path, page) = match spec.rsplit_once(':') {
            Some((p, n)) if n.parse::<usize>().is_ok() => (p, n.parse().unwrap_or(0)),
            _ => (spec.as_str(), 0),
        };
        let data = std::fs::read(path).unwrap_or_default();
        let mut times = Vec::new();
        for _ in 0..iters {
            let t = Instant::now();
            let doc = Document::open(data.clone(), OpenOptions::default())?;
            let _ = doc.render_page(page, &opts);
            times.push(t.elapsed().as_secs_f64() * 1e3);
        }
        times.sort_by(f64::total_cmp);
        let med = times[times.len() / 2];
        total += med;
        println!("{med:9.2} ms  {path}:{page}");
    }
    println!("{total:9.2} ms  total");
    Ok(())
}
