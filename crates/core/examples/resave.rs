//! `resave <in.pdf> <out.pdf> [classic]`: open and save (D15).
use quire_pdf::{Document, OpenOptions, SaveOptions};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(input), Some(output)) = (args.get(1), args.get(2)) else {
        eprintln!("usage: resave <in.pdf> <out.pdf> [classic]");
        std::process::exit(2);
    };
    let opts = SaveOptions {
        xref_stream: args.get(3).map(String::as_str) != Some("classic"),
        ..SaveOptions::default()
    };
    let data = std::fs::read(input).unwrap_or_default();
    let result = Document::open(data, OpenOptions::default()).and_then(|d| d.save(&opts));
    match result {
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
