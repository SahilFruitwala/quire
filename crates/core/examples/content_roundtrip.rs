//! `content_roundtrip <in.pdf> <base.pdf> <rewritten.pdf>`: save the input
//! as is, and again with every page's content parsed and written back
//! (#93). The harness (`tests/harness/content.mjs`) compares the two in
//! pdf.js.
use quire_pdf::{Document, OpenOptions, SaveOptions};

fn run(input: &str, base: &str, rewritten: &str) -> Result<(), String> {
    let data = std::fs::read(input).map_err(|e| e.to_string())?;
    let mut doc = Document::open(data, OpenOptions::default()).map_err(|e| e.to_string())?;
    let opts = SaveOptions::default();
    std::fs::write(base, doc.save(&opts).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    for page in doc.pages().map_err(|e| e.to_string())? {
        let ops = doc.page_ops(&page).map_err(|e| e.to_string())?;
        doc.set_page_ops(page.id, &ops).map_err(|e| e.to_string())?;
    }
    let out = doc.save(&opts).map_err(|e| e.to_string())?;
    std::fs::write(rewritten, out).map_err(|e| e.to_string())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(i), Some(b), Some(r)) = (args.get(1), args.get(2), args.get(3)) else {
        eprintln!("usage: content_roundtrip <in.pdf> <base.pdf> <rewritten.pdf>");
        std::process::exit(2);
    };
    if let Err(e) = run(i, b, r) {
        eprintln!("ERROR {e}");
        std::process::exit(1);
    }
}
