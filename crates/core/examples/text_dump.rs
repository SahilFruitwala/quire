//! `text_dump <in.pdf>...`: per page, the text of every shown glyph in content
//! order (codes mapped through `Font::unicode`, unmapped codes as U+FFFD),
//! as JSON lines `{"file":f,"page":n,"text":"..."}`, then `{"file":f,"ms":t}`
//! (open + extract, best of 3) (#125). Used to compare the
//! Unicode mapping with pdf.js and MuPDF.
use quire_pdf::content::walk_page;
use quire_pdf::{Document, OpenOptions};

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

/// Every page's text (`None` when the file doesn't open).
fn extract(data: &[u8]) -> Option<Vec<Option<String>>> {
    let doc = Document::open(data.to_vec(), OpenOptions::default()).ok()?;
    let pages = doc.pages().ok()?;
    Some(
        pages
            .iter()
            .map(|page| {
                let mut text = String::new();
                walk_page(&doc, page, &mut |v| {
                    let Some(f) = v.font else { return };
                    for g in v.glyphs {
                        text.push_str(&f.unicode(g.code).unwrap_or_else(|| "\u{FFFD}".into()));
                    }
                })
                .ok()
                .map(|()| text)
            })
            .collect(),
    )
}

fn main() {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    if paths.is_empty() {
        eprintln!("usage: text_dump <in.pdf>...");
        std::process::exit(2);
    }
    for path in &paths {
        let data = std::fs::read(path).unwrap_or_default();
        // Best of three, for comparing speed with other engines.
        let mut best = f64::INFINITY;
        let mut pages = None;
        for _ in 0..3 {
            let t = std::time::Instant::now();
            pages = extract(&data);
            best = best.min(t.elapsed().as_secs_f64() * 1e3);
        }
        let Some(pages) = pages else { continue };
        for (n, text) in pages.iter().enumerate() {
            if let Some(text) = text {
                println!(
                    "{{\"file\":{},\"page\":{},\"text\":{}}}",
                    json(path),
                    n.saturating_add(1),
                    json(text)
                );
            }
        }
        println!("{{\"file\":{},\"ms\":{best:.3}}}", json(path));
    }
}
