//! Dev tool: parse every `N G obj` found by byte scan in a PDF and report.
//! Usage: cargo run -p quire-pdf --example scan_objects -- file.pdf
// Dev tool, not library code: D14's no-panic lints do not apply.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::bool_comparison
)]

use quire_pdf::{Diagnostics, Limits, Object, Parser};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: scan_objects <file.pdf>")?;
    let data = std::fs::read(path)?;
    let limits = Limits::default();
    let mut diag = Diagnostics::default();
    let (mut ok, mut streams, mut failed) = (0usize, 0usize, 0usize);
    let mut i = 0;
    while let Some(off) = data
        .get(i..)
        .and_then(|r| r.windows(4).position(|w| w == b" obj"))
    {
        let kw = i + off;
        i = kw + 4;
        // Walk back over "N G" to the start of the line/token.
        let mut start = kw;
        let mut fields = 0;
        while start > 0 && fields < 2 {
            start -= 1;
            let b = data[start];
            if b == b' ' {
                fields += 1;
            } else if !b.is_ascii_digit() {
                start += 1;
                break;
            }
        }
        if start > 0 && data[start].is_ascii_digit() == false {
            start += 1;
        }
        let mut p = Parser::new(&data, &limits, &mut diag);
        match p.parse_indirect(start, &mut |_| None) {
            Ok((_, Object::Stream(_))) => {
                ok += 1;
                streams += 1;
            }
            Ok(_) => ok += 1,
            Err(_) => failed += 1,
        }
    }
    println!(
        "objects parsed: {ok} ({streams} streams), failed: {failed}, warnings: {:?}",
        diag.counts()
            .iter()
            .map(|(c, n)| (c.as_str(), *n))
            .collect::<Vec<_>>()
    );
    Ok(())
}
