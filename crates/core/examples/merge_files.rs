//! `merge_files <out.pdf> <in.pdf>[:ranges] ...` — merge (D16) and save (D15).
use quire_pdf::{Document, MergeInput, OpenOptions, SaveOptions, merge, parse_page_ranges};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((out, ins)) = args.split_first() else {
        eprintln!("usage: merge_files <out.pdf> <in.pdf>[:ranges] ...");
        std::process::exit(2);
    };
    let run = || -> quire_pdf::Result<Vec<u8>> {
        let mut docs = Vec::new();
        for spec in ins {
            let (path, ranges) = match spec.rsplit_once(':') {
                Some((p, r)) if !r.contains('/') => (p, Some(r)),
                _ => (spec.as_str(), None),
            };
            let doc = Document::open(
                std::fs::read(path).unwrap_or_default(),
                OpenOptions::default(),
            )?;
            let sel = match ranges {
                Some(r) => Some(parse_page_ranges(r, doc.pages()?.len())?),
                None => None,
            };
            docs.push((doc, sel));
        }
        let inputs: Vec<MergeInput<'_>> = docs
            .iter()
            .map(|(doc, sel)| MergeInput {
                doc,
                pages: sel.as_deref(),
            })
            .collect();
        let merged = merge(&inputs)?;
        for w in merged.warnings() {
            eprintln!("warning {}: {}", w.code.as_str(), w.msg);
        }
        merged.save(&SaveOptions::default())
    };
    match run() {
        Ok(bytes) => {
            if let Err(e) = std::fs::write(out, bytes) {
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
