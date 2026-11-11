//! Print `num gen kind` for every object, for black-box comparison with qpdf.
use quire_pdf::{Document, Object, OpenOptions};

fn kind(o: &Object) -> &'static str {
    match o {
        Object::Null => "null",
        Object::Bool(_) => "bool",
        Object::Integer(_) | Object::Real(_) => "number",
        Object::Name(_) => "name",
        Object::String(_) => "string",
        Object::Array(_) => "array",
        Object::Dict(_) => "dict",
        Object::Stream(_) => "stream",
        Object::Ref(_) => "ref",
    }
}

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: doc_dump <file.pdf>");
        std::process::exit(2);
    };
    let data = std::fs::read(&path).unwrap_or_default();
    let doc = match Document::open(data, OpenOptions::default()) {
        Ok(d) => d,
        Err(e) => {
            println!("ERROR {e}");
            return;
        }
    };
    for id in doc.object_ids() {
        match doc.get(id) {
            Ok(o) => {
                let mut k = kind(o).to_string();
                if let Object::Stream(s) = o
                    && let Err(e) = doc.decoded(s)
                {
                    k = format!("stream decode-error:{:?}", e.kind);
                }
                println!("{} {} {k}", id.num, id.generation);
            }
            Err(e) => println!("{} {} ERROR {e}", id.num, id.generation),
        }
    }
    for w in doc.warnings() {
        eprintln!("warning {}: {}", w.code.as_str(), w.msg);
    }
}
