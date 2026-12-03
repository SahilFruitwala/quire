//! `gray <in.pdf> <base.pdf> <gray.pdf> [--all] [--clean]`: save the input
//! with lossless compression, and again with content colours turned gray
//! (#207, D146). `--all` also converts images (D134), as JS `grayscale`
//! does; `--clean` also cleans and trims (D142, D133). Prints both sizes,
//! both save times in ms, and 1 when the document uses a blend mode other
//! than Normal (gray doesn't commute with those), else 0. The harness (`tests/harness/gray.mjs`)
//! compares the two in pdf.js.
use quire_pdf::{Document, ImageOptions, OpenOptions, SaveOptions};

fn run(
    input: &str,
    base: &str,
    gray: &str,
    all: bool,
    clean: bool,
) -> Result<(usize, usize, f64, f64, bool), String> {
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
    // Dictionaries written plain, to look for /BM.
    let plain = doc
        .save(&SaveOptions {
            xref_stream: false,
            ..SaveOptions::default()
        })
        .map_err(|e| e.to_string())?;
    let blends = blend_modes(&plain);
    std::fs::write(base, &a).map_err(|e| e.to_string())?;
    std::fs::write(gray, &b).map_err(|e| e.to_string())?;
    Ok((
        a.len(),
        b.len(),
        ta.as_secs_f64() * 1e3,
        tb.as_secs_f64() * 1e3,
        blends,
    ))
}

/// Whether `/BM` names a blend mode other than Normal or Compatible: a
/// name, or an array of names.
fn blend_modes(pdf: &[u8]) -> bool {
    let delim = |b: &u8| b.is_ascii_whitespace() || b"/[]<>()".contains(b);
    let mut at = 0;
    while let Some(i) = pdf
        .get(at..)
        .and_then(|r| r.windows(3).position(|w| w == b"/BM"))
    {
        let start = at.saturating_add(i).saturating_add(3);
        at = start;
        let rest = pdf.get(start..).unwrap_or_default();
        let rest: Vec<u8> = rest
            .iter()
            .skip_while(|b| b.is_ascii_whitespace())
            .copied()
            .collect();
        let value: &[u8] = match rest.first() {
            Some(b'[') => {
                let end = rest.iter().position(|b| *b == b']').unwrap_or(rest.len());
                rest.get(1..end).unwrap_or_default()
            }
            Some(b'/') => {
                let end = rest
                    .iter()
                    .skip(1)
                    .position(delim)
                    .map_or(rest.len(), |p| p.saturating_add(1));
                rest.get(..end).unwrap_or_default()
            }
            _ => continue,
        };
        let names = String::from_utf8_lossy(value);
        if names
            .split(|c: char| c == '/' || c.is_ascii_whitespace())
            .any(|n| !n.is_empty() && n != "Normal" && n != "Compatible")
        {
            return true;
        }
    }
    false
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(i), Some(b), Some(g)) = (args.get(1), args.get(2), args.get(3)) else {
        eprintln!("usage: gray <in.pdf> <base.pdf> <gray.pdf> [--all] [--clean]");
        std::process::exit(2);
    };
    let flag = |f: &str| args.iter().skip(4).any(|a| a == f);
    match run(i, b, g, flag("--all"), flag("--clean")) {
        Ok((a, b, ta, tb, blend)) => println!("{a} {b} {ta:.2} {tb:.2} {}", u8::from(blend)),
        Err(e) => {
            eprintln!("ERROR {e}");
            std::process::exit(1);
        }
    }
}
