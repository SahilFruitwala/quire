//! `text_page <in.pdf>...`: each page's structured text (#126) as plain
//! text, one JSON line per page `{"file":f,"page":n,"text":"..."}` (or
//! `"error"`), then `{"file":f,"ms":t}` (open + extract every page, best
//! of 3). Used by `tests/harness/text.mjs` to compare with pdf.js.
//! `--cid-maps <dir>` registers every `Adobe-*-UCS2` CMap in `dir` (the
//! quire-cmaps package, D107).
use quire_pdf::{CidMaps, Document, OpenOptions, TextOptions};

fn json(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn extract(data: &[u8], cid_maps: &CidMaps) -> Option<Vec<Result<String, String>>> {
    let opts = OpenOptions {
        cid_maps: cid_maps.clone(),
        ..OpenOptions::default()
    };
    let doc = Document::open(data.to_vec(), opts).ok()?;
    let n = doc.pages().ok()?.len();
    let opts = TextOptions::default();
    Some(
        (0..n)
            .map(|i| {
                doc.page_text(i, &opts)
                    .map(|t| t.text())
                    .map_err(|e| e.to_string())
            })
            .collect(),
    )
}

fn main() {
    let mut paths: Vec<String> = std::env::args().skip(1).collect();
    let mut cid_maps = CidMaps::new();
    if paths.first().map(String::as_str) == Some("--cid-maps") && paths.len() > 1 {
        let dir = paths.remove(1);
        paths.remove(0);
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| {
                eprintln!("{dir}: {e}");
                std::process::exit(2)
            })
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.to_string_lossy().ends_with("-UCS2"))
            .collect();
        names.sort();
        for p in names {
            if let Err(e) = cid_maps.add(&std::fs::read(&p).unwrap_or_default()) {
                eprintln!("{}: {e}", p.display());
                std::process::exit(2);
            }
        }
    }
    if paths.is_empty() {
        eprintln!("usage: text_page [--cid-maps <dir>] <in.pdf>...");
        std::process::exit(2);
    }
    for path in &paths {
        let data = std::fs::read(path).unwrap_or_default();
        let mut best = f64::INFINITY;
        let mut pages = None;
        for _ in 0..3 {
            let t = std::time::Instant::now();
            pages = extract(&data, &cid_maps);
            best = best.min(t.elapsed().as_secs_f64() * 1e3);
        }
        for (i, p) in pages.into_iter().flatten().enumerate() {
            match p {
                Ok(t) => println!(
                    "{{\"file\":{},\"page\":{},\"text\":{}}}",
                    json(path),
                    i,
                    json(&t)
                ),
                Err(e) => println!(
                    "{{\"file\":{},\"page\":{},\"error\":{}}}",
                    json(path),
                    i,
                    json(&e)
                ),
            }
        }
        println!("{{\"file\":{},\"ms\":{best:.3}}}", json(path));
    }
}
