//! Compare normal save vs compressed save over a set of files:
//! `cargo run --release --example compress_sweep -- <files...>`
use quire_pdf::{Document, OpenOptions, SaveOptions};

fn main() {
    let (mut tin, mut tplain, mut tcomp) = (0usize, 0usize, 0usize);
    for path in std::env::args().skip(1) {
        let Ok(data) = std::fs::read(&path) else {
            continue;
        };
        let Ok(doc) = Document::open(data.clone(), OpenOptions::default()) else {
            continue;
        };
        let Ok(pages) = doc.page_tree().map(|t| t.pages.len()) else {
            continue;
        };
        let Ok(plain) = doc.save(&SaveOptions::default()) else {
            continue;
        };
        let t = std::time::Instant::now();
        let comp = match doc.save(&SaveOptions {
            compress: true,
            ..SaveOptions::default()
        }) {
            Ok(c) => c,
            Err(e) => {
                println!("ERR {path}: {e}");
                continue;
            }
        };
        let ms = t.elapsed().as_secs_f64() * 1e3;
        let re = Document::open(comp.clone(), OpenOptions::default())
            .and_then(|d| d.page_tree().map(|t| t.pages.len()));
        if re.as_ref().ok() != Some(&pages) {
            let rp = Document::open(plain.clone(), OpenOptions::default())
                .and_then(|d| d.page_tree().map(|t| t.pages.len()));
            println!("BAD {path}: pages {pages} -> {re:?} (plain save: {rp:?})");
        }
        if comp.len() > plain.len() {
            println!("BIGGER {path}: {} > {}", comp.len(), plain.len());
        }
        tin = tin.saturating_add(data.len());
        tplain = tplain.saturating_add(plain.len());
        tcomp = tcomp.saturating_add(comp.len());
        println!(
            "{:>10} {:>10} {:>10} {:>8.1}ms {}",
            data.len(),
            plain.len(),
            comp.len(),
            ms,
            path
        );
    }
    println!("TOTAL in {tin} plain {tplain} compress {tcomp}");
}
