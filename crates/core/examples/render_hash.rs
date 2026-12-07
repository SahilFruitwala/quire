//! `render_hash <list.txt> <out.txt> [scales] [formats] [pages]` — render
//! pages 1–`pages` (default 3) of every file in the list at each scale
//! (default `1.5,0.25`) and pixel format (default `rgba`; also `rgb`,
//! `gray`, `graya`) and write one line per render: file, page, scale,
//! format and a hash of the pixels (or the error). Two builds' outputs are
//! byte-identical when `diff` finds nothing. Runs a thread per core.
#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use quire_pdf::{Document, OpenOptions, PixelFormat, RenderOptions};

fn format(s: &str) -> PixelFormat {
    match s {
        "rgb" => PixelFormat::Rgb,
        "gray" => PixelFormat::Gray,
        "graya" => PixelFormat::GrayAlpha,
        _ => PixelFormat::Rgba,
    }
}

fn one(path: &str, scales: &[f64], formats: &[String], pages: usize) -> Vec<String> {
    let mut out = Vec::new();
    let data = std::fs::read(path).unwrap_or_default();
    let doc = match Document::open(data, OpenOptions::default()) {
        Ok(d) => d,
        Err(e) => return vec![format!("{path}\topen\t{e}")],
    };
    let n = doc.pages().map_or(0, |p| p.len()).min(pages);
    for page in 0..n {
        for &scale in scales {
            for f in formats {
                let mut o = RenderOptions::default();
                o.scale = scale;
                o.format = format(f);
                let line = match doc.render_page(page, &o) {
                    Ok(p) => {
                        let mut h = DefaultHasher::new();
                        (p.width, p.height, p.stride).hash(&mut h);
                        p.data.hash(&mut h);
                        format!("{:016x}", h.finish())
                    }
                    Err(e) => format!("error {e}"),
                };
                out.push(format!("{path}\t{page}\t{scale}\t{f}\t{line}"));
            }
        }
    }
    out
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 2 {
        eprintln!("usage: render_hash <list.txt> <out.txt> [scales] [formats] [pages]");
        std::process::exit(2);
    }
    let list = std::fs::read_to_string(&a[0]).unwrap_or_default();
    let files: Vec<&str> = list.lines().filter(|l| !l.is_empty()).collect();
    let scales: Vec<f64> = a
        .get(2)
        .map_or("1.5,0.25", String::as_str)
        .split(',')
        .filter_map(|s| s.parse().ok())
        .collect();
    let formats: Vec<String> = a
        .get(3)
        .map_or("rgba", String::as_str)
        .split(',')
        .map(str::to_owned)
        .collect();
    let pages: usize = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(3);
    let next = AtomicUsize::new(0);
    let results = Mutex::new(vec![Vec::new(); files.len()]);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(path) = files.get(i) else { break };
                    let lines = std::panic::catch_unwind(|| one(path, &scales, &formats, pages))
                        .unwrap_or_else(|_| vec![format!("{path}\tpanic")]);
                    if let Ok(mut r) = results.lock() {
                        r[i] = lines;
                    }
                }
            });
        }
    });
    let r = results.into_inner().unwrap_or_default();
    let text: String = r.into_iter().flatten().map(|l| l + "\n").collect();
    std::fs::write(&a[1], text).unwrap_or_else(|e| eprintln!("{e}"));
}
