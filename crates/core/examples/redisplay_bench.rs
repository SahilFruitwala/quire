//! `redisplay_bench <list.txt> [runs]` — what a viewer asks of one open
//! document, with one [`RenderCache`] kept between renders, as `Pdf` keeps
//! it. Per file, on page 1:
//!
//! - `open`: opening the document and rendering at 1×, cold;
//! - `zoom`: 1.1×, 1.25×, 1.5×, 1.75×, 2×, 2.5×, 3×, 4× in turn;
//! - `pan`: at 4×, a viewport of a quarter of the page in four places;
//! - `again`: 1× again;
//! - `flip`: page 2 at 1×, then page 1 at 1× (one page documents: page 1
//!   twice).
//!
//! Prints each phase's total over all files, in ms, the median of `runs`
//! (default 3), and a hash of every pixel rendered, so two builds can be
//! checked for the same output.
#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Instant;

use quire_pdf::{Document, OpenOptions, RenderCache, RenderOptions};

const PHASES: [&str; 5] = ["open", "zoom", "pan", "again", "flip"];
const ZOOMS: [f64; 8] = [1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0];

fn opts(scale: f64, region: Option<[u32; 4]>) -> RenderOptions {
    let mut o = RenderOptions::default();
    o.scale = scale;
    o.region = region;
    o
}

/// One file's phases, in ms, hashing what was rendered into `h`.
fn session(data: &[u8], h: &mut DefaultHasher) -> Option<[f64; 5]> {
    let mut t = [0.0; 5];
    let mut cache = RenderCache::new();
    let mut go = |doc: &Document, page: usize, o: &RenderOptions, h: &mut DefaultHasher| {
        let start = Instant::now();
        let r = doc.render_page_with(page, o, &mut cache);
        let ms = start.elapsed().as_secs_f64() * 1e3;
        match r {
            Ok(p) => {
                (p.width, p.height).hash(h);
                p.data.hash(h);
            }
            Err(e) => e.to_string().hash(h),
        }
        ms
    };
    let start = Instant::now();
    let doc = Document::open(data.to_vec(), OpenOptions::default()).ok()?;
    let open = start.elapsed().as_secs_f64() * 1e3;
    t[0] = open + go(&doc, 0, &opts(1.0, None), h);
    for z in ZOOMS {
        t[1] += go(&doc, 0, &opts(z, None), h);
    }
    // The 4× page's size, as rendering works it out from the displayed
    // size, for the viewports.
    let info = doc.page_info(0).ok()?;
    let side = |v: f64| (v * 4.0 - 1e-6).ceil().max(1.0) as u32;
    let (w, h4) = (side(info.width), side(info.height));
    let (vw, vh) = ((w / 2).max(1), (h4 / 2).max(1));
    for (x, y) in [(0, 0), (w - vw, 0), (w / 4, h4 / 4), (0, h4 - vh)] {
        t[2] += go(&doc, 0, &opts(4.0, Some([x, y, vw, vh])), h);
    }
    t[3] = go(&doc, 0, &opts(1.0, None), h);
    let second = usize::from(doc.pages().map_or(0, |p| p.len()) > 1);
    t[4] = go(&doc, second, &opts(1.0, None), h) + go(&doc, 0, &opts(1.0, None), h);
    Some(t)
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let Some(list) = a.first().and_then(|p| std::fs::read_to_string(p).ok()) else {
        eprintln!("usage: redisplay_bench <list.txt> [runs]");
        std::process::exit(2);
    };
    let runs: usize = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(3);
    let files: Vec<Vec<u8>> = list
        .lines()
        .filter(|l| !l.is_empty())
        .filter_map(|p| std::fs::read(p).ok())
        .collect();
    let mut all: Vec<[f64; 5]> = Vec::new();
    let mut hash = 0u64;
    for _ in 0..runs {
        let mut sum = [0.0; 5];
        let mut h = DefaultHasher::new();
        for f in &files {
            if let Some(t) = session(f, &mut h) {
                for (s, v) in sum.iter_mut().zip(t) {
                    *s += v;
                }
            }
        }
        all.push(sum);
        hash = h.finish();
    }
    for (i, name) in PHASES.iter().enumerate() {
        let mut v: Vec<f64> = all.iter().map(|s| s[i]).collect();
        v.sort_by(f64::total_cmp);
        println!("{name:6} {:10.1}", v[v.len() / 2]);
    }
    let mut v: Vec<f64> = all.iter().map(|s| s.iter().sum()).collect();
    v.sort_by(f64::total_cmp);
    println!("total  {:10.1}", v[v.len() / 2]);
    println!("hash   {hash:016x}");
}
