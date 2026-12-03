//! Sizes and times of every step of a save to a target size (D141):
//! `cargo run --release --example target_sweep -- <files...>`
//!
//! One line per file: input bytes, then bytes and milliseconds for each
//! step (0 lossless, then `TARGET_LADDER`), all saves of one open document.
//! Saves are deterministic (D140), so any target's search can be replayed
//! from these sizes.
use quire_pdf::{Document, OpenOptions, SaveOptions, TARGET_LADDER, target_step_options};

fn main() {
    let gray = std::env::var("GRAY").is_ok_and(|v| v == "1");
    for path in std::env::args().skip(1) {
        let Ok(data) = std::fs::read(&path) else {
            continue;
        };
        let mut row = format!("{path} {}", data.len());
        let Ok(doc) = Document::open(data, OpenOptions::default()) else {
            println!("{row} OPEN-ERR");
            continue;
        };
        for step in 0..=TARGET_LADDER.len() {
            let t = std::time::Instant::now();
            let out = doc.save(&target_step_options(&SaveOptions::default(), step, gray));
            let ms = t.elapsed().as_secs_f64() * 1e3;
            match out {
                Ok(b) => row.push_str(&format!(" {} {ms:.1}", b.len())),
                Err(_) => row.push_str(" ERR 0"),
            }
        }
        println!("{row}");
    }
}
