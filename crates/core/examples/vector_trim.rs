//! `vector_trim <in.pdf> <base.pdf> <trimmed.pdf>`: save the input with
//! lossless compression, and again with vector precision trimmed too
//! (#108). Prints both sizes. The harness (`tests/harness/vectors.mjs`)
//! compares the two in pdf.js.
use quire_pdf::{Document, OpenOptions, SaveOptions};

fn run(input: &str, base: &str, trimmed: &str) -> Result<(usize, usize), String> {
    let data = std::fs::read(input).map_err(|e| e.to_string())?;
    let doc = Document::open(data, OpenOptions::default()).map_err(|e| e.to_string())?;
    let mut opts = SaveOptions {
        compress: true,
        ..SaveOptions::default()
    };
    let a = doc.save(&opts).map_err(|e| e.to_string())?;
    opts.trim_vectors = true;
    let b = doc.save(&opts).map_err(|e| e.to_string())?;
    std::fs::write(base, &a).map_err(|e| e.to_string())?;
    std::fs::write(trimmed, &b).map_err(|e| e.to_string())?;
    Ok((a.len(), b.len()))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(i), Some(b), Some(t)) = (args.get(1), args.get(2), args.get(3)) else {
        eprintln!("usage: vector_trim <in.pdf> <base.pdf> <trimmed.pdf>");
        std::process::exit(2);
    };
    match run(i, b, t) {
        Ok((a, b)) => println!("{a} {b}"),
        Err(e) => {
            eprintln!("ERROR {e}");
            std::process::exit(1);
        }
    }
}
