//! `gray <in.pdf> <base.pdf> <gray.pdf> [--all] [--clean]`: save the input
//! with lossless compression, and again with content colours turned gray
//! (#207, D146). `--all` also converts images (D134), as JS `grayscale`
//! does; `--clean` also cleans and trims (D142, D133). Prints both sizes,
//! then both save times in ms. The harness (`tests/harness/gray.mjs`)
//! compares the two in pdf.js.
use quire_pdf::{Document, ImageOptions, OpenOptions, SaveOptions};

fn run(
    input: &str,
    base: &str,
    gray: &str,
    all: bool,
    clean: bool,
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
    opts.grayscale_content = true;
    opts.clean = clean;
    opts.trim_vectors = clean;
    if all {
        opts.images = Some(ImageOptions {
            grayscale: true,
            ..ImageOptions::default()
        });
    }
    let t = std::time::Instant::now();
    let b = doc.save(&opts).map_err(|e| e.to_string())?;
    let tb = t.elapsed();
    std::fs::write(base, &a).map_err(|e| e.to_string())?;
    std::fs::write(gray, &b).map_err(|e| e.to_string())?;
    Ok((
        a.len(),
        b.len(),
        ta.as_secs_f64() * 1e3,
        tb.as_secs_f64() * 1e3,
    ))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(i), Some(b), Some(g)) = (args.get(1), args.get(2), args.get(3)) else {
        eprintln!("usage: gray <in.pdf> <base.pdf> <gray.pdf> [--all] [--clean]");
        std::process::exit(2);
    };
    let flag = |f: &str| args.iter().skip(4).any(|a| a == f);
    match run(i, b, g, flag("--all"), flag("--clean")) {
        Ok((a, b, ta, tb)) => println!("{a} {b} {ta:.2} {tb:.2}"),
        Err(e) => {
            eprintln!("ERROR {e}");
            std::process::exit(1);
        }
    }
}
