//! Dev tool: print the loaded xref in the same format as `qpdf --show-xref`
//! so the two can be diffed. Usage: cargo run --example xref_dump -- file.pdf
use quire_pdf::{Diagnostics, Limits, XrefEntry, xref};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: xref_dump <file.pdf>")?;
    let data = std::fs::read(path)?;
    let mut diag = Diagnostics::default();
    let x = xref::load(&data, &Limits::default(), &mut diag)?;
    for (num, e) in &x.entries {
        match e {
            XrefEntry::InUse { offset, generation } => {
                println!("{num}/{generation}: uncompressed; offset = {offset}")
            }
            XrefEntry::Compressed { stream, index } => {
                println!("{num}/0: compressed; stream = {stream}, index = {index}")
            }
            XrefEntry::Free => {}
        }
    }
    for w in diag.warnings() {
        eprintln!("warning: {} {}", w.code.as_str(), w.msg);
    }
    eprintln!("reconstructed: {}", x.reconstructed);
    Ok(())
}
