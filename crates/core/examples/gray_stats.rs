//! `gray_stats <file.pdf>...`: for each file, save with lossy images and
//! again with `grayscale` too (D134), and print one line of JSON: the image
//! XObjects in the input and in the gray output by kind of colour space,
//! both sizes and both save times (native). Dev tool for D134's numbers.
// Dev tool, not library code: D14's no-panic lints do not apply.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::time::Instant;

use quire_pdf::{Document, ImageOptions, Object, OpenOptions, SaveOptions};

/// Image XObjects by colour space: gray (incl. masks and Indexed over
/// gray), colour (RGB, CMYK, ICC with 3 or 4 components, Indexed over those,
/// Lab), and other (Separation, DeviceN, unreadable).
fn kinds(doc: &Document) -> [usize; 3] {
    let mut out = [0; 3];
    for id in doc.object_ids() {
        let Ok(Object::Stream(s)) = doc.get(id) else {
            continue;
        };
        if s.dict.get(b"Subtype").and_then(Object::as_name) != Some(b"Image") {
            continue;
        }
        let k = if matches!(s.dict.get(b"ImageMask"), Some(Object::Bool(true))) {
            0
        } else {
            match s.dict.get(b"ColorSpace") {
                Some(cs) => kind(doc, cs, 0),
                None => 2,
            }
        };
        out[k] += 1;
    }
    out
}

fn kind(doc: &Document, cs: &Object, depth: usize) -> usize {
    let Ok(cs) = doc.resolve(cs) else { return 2 };
    match cs {
        Object::Name(n) => match n.as_bytes() {
            b"DeviceGray" | b"G" | b"CalGray" => 0,
            b"DeviceRGB" | b"RGB" | b"DeviceCMYK" | b"CMYK" | b"CalRGB" => 1,
            _ => 2,
        },
        Object::Array(a) => match a.first().and_then(Object::as_name) {
            Some(b"Indexed" | b"I") if depth < 4 => a.get(1).map_or(2, |b| kind(doc, b, depth + 1)),
            Some(b"ICCBased") => {
                let n = a.get(1).and_then(|s| match doc.resolve(s) {
                    Ok(Object::Stream(s)) => match s.dict.get(b"N") {
                        Some(Object::Integer(n)) => Some(*n),
                        _ => None,
                    },
                    _ => None,
                });
                match n {
                    Some(1) => 0,
                    Some(3 | 4) => 1,
                    _ => 2,
                }
            }
            Some(b"CalGray") => 0,
            Some(b"CalRGB" | b"Lab") => 1,
            _ => 2,
        },
        _ => 2,
    }
}

fn run(path: &str) -> Result<String, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let doc = Document::open(data, OpenOptions::default()).map_err(|e| e.to_string())?;
    let before = kinds(&doc);
    let mut opts = SaveOptions {
        compress: true,
        images: Some(ImageOptions::default()),
        ..SaveOptions::default()
    };
    let t = Instant::now();
    let lossy = doc.save(&opts).map_err(|e| e.to_string())?;
    let lossy_ms = t.elapsed().as_secs_f64() * 1e3;
    opts.images = Some(ImageOptions {
        grayscale: true,
        ..ImageOptions::default()
    });
    let t = Instant::now();
    let gray = doc.save(&opts).map_err(|e| e.to_string())?;
    let gray_ms = t.elapsed().as_secs_f64() * 1e3;
    let after =
        kinds(&Document::open(gray.clone(), OpenOptions::default()).map_err(|e| e.to_string())?);
    Ok(format!(
        "{{\"input\":{},\"lossy\":{},\"gray\":{},\"lossyMs\":{lossy_ms:.1},\"grayMs\":{gray_ms:.1},\"before\":{before:?},\"after\":{after:?}}}",
        std::fs::metadata(path).map_or(0, |m| m.len()),
        lossy.len(),
        gray.len(),
    ))
}

fn main() {
    for path in std::env::args().skip(1) {
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        match run(&path) {
            Ok(j) => println!("{{\"file\":\"{name}\",{}", &j[1..]),
            Err(e) => println!("{{\"file\":\"{name}\",\"error\":{e:?}}}"),
        }
    }
}
