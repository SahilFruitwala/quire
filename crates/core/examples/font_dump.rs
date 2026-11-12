//! `font_dump <in.pdf> <dir>`: write every embedded TrueType program
//! (FontFile2), decoded, as `<dir>/<n>.ttf`; prints `n FontName` per font.
use quire_pdf::{Document, Object, OpenOptions};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(input), Some(dir)) = (args.get(1), args.get(2)) else {
        eprintln!("usage: font_dump <in.pdf> <dir>");
        std::process::exit(2);
    };
    let data = std::fs::read(input).unwrap_or_default();
    let Ok(doc) = Document::open(data, OpenOptions::default()) else {
        std::process::exit(1);
    };
    for id in doc.object_ids() {
        let Ok(Object::Dict(d)) = doc.get(id) else {
            continue;
        };
        let Ok(Object::Stream(s)) = doc.get_key(d, b"FontFile2") else {
            continue;
        };
        let name = match d.get(b"FontName") {
            Some(Object::Name(n)) => String::from_utf8_lossy(n.as_bytes()).into_owned(),
            _ => String::new(),
        };
        if let Ok(bytes) = doc.decoded(s) {
            let _ = std::fs::write(format!("{dir}/{}.ttf", id.num), bytes);
            println!("{} {name}", id.num);
        }
    }
}
