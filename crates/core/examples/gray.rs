//! `gray <in.pdf> <base.pdf> <gray.pdf> [--all] [--clean]`: save the input
//! with lossless compression, and again with content colours turned gray
//! (#207, D146). `--all` also converts images (D134), as JS `grayscale`
//! does; `--clean` also cleans and trims (D142, D133). Prints both sizes,
//! both save times in ms, and 1 when gray doesn't commute with how the
//! document composites, else 0: it uses a blend mode other than Normal,
//! or CMYK (whose black-point compensation isn't linear) with constant
//! alpha below 1 or a soft mask. The harness (`tests/harness/gray.mjs`)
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
    let blends = blend_modes(&plain) || (cmyk(&doc, &plain) && transparent(&plain));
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

/// Whether the document uses CMYK: a `/DeviceCMYK` or four-component ICC
/// space, or `k`/`K` in a content stream (any stream that isn't an image).
fn cmyk(doc: &Document, plain: &[u8]) -> bool {
    let has = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
    if has(plain, b"/DeviceCMYK") || has(plain, b"/N 4") {
        return true;
    }
    doc.object_ids().into_iter().any(|id| {
        let Ok(quire_pdf::object::Object::Stream(s)) = doc.get(id) else {
            return false;
        };
        if s.dict.get(b"Subtype").and_then(|o| o.as_name()) == Some(b"Image".as_slice()) {
            return false;
        }
        let Ok(data) = doc.decoded(s) else {
            return false;
        };
        let delim = |b: u8| b.is_ascii_whitespace() || b"/[]<>()".contains(&b);
        data.windows(3)
            .any(|w| matches!(w, [a, b'k' | b'K', c] if delim(*a) && delim(*c)))
    })
}

/// Whether `/ca` or `/CA` is below 1, or an `/SMask` is not `/None`.
fn transparent(pdf: &[u8]) -> bool {
    let after = |key: &[u8]| {
        let mut out = Vec::new();
        let mut at = 0;
        while let Some(i) = pdf
            .get(at..)
            .and_then(|r| r.windows(key.len()).position(|w| w == key))
        {
            let start = at.saturating_add(i).saturating_add(key.len());
            at = start;
            let rest = pdf.get(start..).unwrap_or_default();
            let rest: Vec<u8> = rest
                .iter()
                .skip_while(|b| b.is_ascii_whitespace())
                .take(16)
                .copied()
                .collect();
            out.push(rest);
        }
        out
    };
    let below_one = |v: &Vec<u8>| {
        let n: String = v
            .iter()
            .take_while(|b| b.is_ascii_digit() || **b == b'.' || **b == b'-')
            .map(|b| char::from(*b))
            .collect();
        n.parse::<f64>().is_ok_and(|x| x < 1.0)
    };
    after(b"/ca")
        .iter()
        .chain(after(b"/CA").iter())
        .any(below_one)
        || after(b"/SMask").iter().any(|v| !v.starts_with(b"/None"))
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
