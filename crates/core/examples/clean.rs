//! `clean <in.pdf> <base.pdf> <cleaned.pdf>`: save the input with
//! lossless compression, and again cleaned too (#141). Prints both sizes, then
//! both save times in ms.
//! `--trim` also trims vector precision in the cleaned save (D133).
//! The harness (`tests/harness/clean.mjs`) compares the two in pdf.js.
use quire_pdf::{Document, OpenOptions, SaveOptions};

fn run(
    input: &str,
    base: &str,
    cleaned: &str,
    trim: bool,
) -> Result<(usize, usize, f64, f64), String> {
    let data = std::fs::read(input).map_err(|e| e.to_string())?;
    let doc = Document::open(data, OpenOptions::default()).map_err(|e| e.to_string())?;
    let mut opts = SaveOptions {
        compress: true,
        ..SaveOptions::default()
    };
    let t = std::time::Instant::now();
    let a = doc.save(&opts).map_err(|e| e.to_string())?;
    let ta = t.elapsed();
    opts.clean = true;
    opts.trim_vectors = trim;
    let t = std::time::Instant::now();
    let b = doc.save(&opts).map_err(|e| e.to_string())?;
    let tb = t.elapsed();
    std::fs::write(base, &a).map_err(|e| e.to_string())?;
    std::fs::write(cleaned, &b).map_err(|e| e.to_string())?;
    Ok((
        a.len(),
        b.len(),
        ta.as_secs_f64() * 1e3,
        tb.as_secs_f64() * 1e3,
    ))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(i), Some(b), Some(t)) = (args.get(1), args.get(2), args.get(3)) else {
        eprintln!("usage: clean <in.pdf> <base.pdf> <cleaned.pdf>");
        std::process::exit(2);
    };
    let trim = args.get(4).is_some_and(|a| a == "--trim");
    match run(i, b, t, trim) {
        Ok((a, b, ta, tb)) => println!("{a} {b} {ta:.2} {tb:.2}"),
        Err(e) => {
            eprintln!("ERROR {e}");
            std::process::exit(1);
        }
    }
}
