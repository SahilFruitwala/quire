//! `compress_file <in.pdf> <out.pdf> [nofonts]`: lossless compress (D22, D41).
use quire_pdf::{Document, OpenOptions, SaveOptions};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(input), Some(output)) = (args.get(1), args.get(2)) else {
        eprintln!("usage: compress_file <in.pdf> <out.pdf> [nofonts]");
        std::process::exit(2);
    };
    let opts = SaveOptions {
        compress: true,
        subset_fonts: args.get(3).map(String::as_str) != Some("nofonts"),
        ..SaveOptions::default()
    };
    let data = std::fs::read(input).unwrap_or_default();
    match Document::open(data, OpenOptions::default()).and_then(|d| d.save(&opts)) {
        Ok(bytes) => {
            if let Err(e) = std::fs::write(output, bytes) {
                eprintln!("write: {e}");
                std::process::exit(1);
            }
        }
        Err(e) => {
            eprintln!("ERROR {e}");
            std::process::exit(1);
        }
    }
}
