//! `text_page <in.pdf>...`: each page's structured text (#126) as plain
//! text, one JSON line per page `{"file":f,"page":n,"text":"..."}` (or
//! `"error"`), then `{"file":f,"ms":t}` (open + extract every page, best
//! of 3). Used by `tests/harness/text.mjs` to compare with pdf.js.
use quire_pdf::{Document, OpenOptions, TextOptions};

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

fn extract(data: &[u8]) -> Option<Vec<Result<String, String>>> {
    let doc = Document::open(data.to_vec(), OpenOptions::default()).ok()?;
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
    let paths: Vec<String> = std::env::args().skip(1).collect();
    if paths.is_empty() {
        eprintln!("usage: text_page <in.pdf>...");
        std::process::exit(2);
    }
    for path in &paths {
        let data = std::fs::read(path).unwrap_or_default();
        let mut best = f64::INFINITY;
        let mut pages = None;
        for _ in 0..3 {
            let t = std::time::Instant::now();
            pages = extract(&data);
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
