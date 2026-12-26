//! `info`.

use std::fmt::Write;

use quire_pdf::{FieldKind, OutlineItem};
use serde_json::{Map, Value, json};

use crate::args::Info;
use crate::error::{Context, Result, Status};
use crate::io::{self, Session};
use crate::show::{num, printable, round2};

struct Summary {
    /// Width and height of every page, in points.
    pages: Vec<(f64, f64)>,
    encrypted: bool,
    /// JSON key, label and value of each field that is set.
    metadata: Vec<(&'static str, &'static str, String)>,
    fields: usize,
    signatures: usize,
    attachments: usize,
    bookmarks: usize,
}

pub fn run(session: &Session, args: &Info) -> Result<Status> {
    let output = args.report.output.as_deref();
    if let Some(output) = output {
        session.check_output(output, &[&args.input])?;
    }
    let input = session.open(&args.input)?;
    let (doc, name) = (&input.doc, &input.name);

    let mut pages = Vec::new();
    for i in 0..doc.pages().context(name)?.len() {
        let page = doc.page_info(i).context(name)?;
        pages.push((round2(page.width), round2(page.height)));
    }
    let m = doc.metadata().context(name)?;
    let metadata = [
        ("title", "Title", m.title),
        ("author", "Author", m.author),
        ("subject", "Subject", m.subject),
        ("keywords", "Keywords", m.keywords),
        ("creator", "Creator", m.creator),
        ("producer", "Producer", m.producer),
        ("creationDate", "Created", m.creation_date),
        ("modDate", "Modified", m.mod_date),
    ];
    let fields = doc.fields().context(name)?;
    let summary = Summary {
        pages,
        encrypted: doc.was_encrypted(),
        metadata: metadata
            .into_iter()
            .filter_map(|(key, label, value)| Some((key, label, value?)))
            .collect(),
        signatures: fields
            .iter()
            .filter(|f| f.kind == FieldKind::Signature)
            .count(),
        fields: fields.len(),
        attachments: doc.attachments().context(name)?.len(),
        bookmarks: outline_len(&doc.outline().context(name)?),
    };
    session.warnings(name, doc);
    let report = if args.json {
        as_json(&summary)
    } else {
        as_text(&summary)
    };
    io::write_report(output, &report)?;
    Ok(Status::Success)
}

fn outline_len(items: &[OutlineItem]) -> usize {
    let mut left: Vec<&OutlineItem> = items.iter().collect();
    let mut n = 0;
    while let Some(item) = left.pop() {
        n += 1;
        left.extend(&item.children);
    }
    n
}

fn as_text(s: &Summary) -> String {
    let mut out = format!("Pages: {}\nPage sizes:\n", s.pages.len());
    // Writing to a `String` can't fail.
    let mut first = 1;
    for group in s.pages.chunk_by(|a, b| a == b) {
        let last = first + group.len() - 1;
        if let Some(&(width, height)) = group.first() {
            let range = if first == last {
                first.to_string()
            } else {
                format!("{first}-{last}")
            };
            let _ = writeln!(out, "  {range}: {} x {} pt", num(width), num(height));
        }
        first = last + 1;
    }
    let yes_no = if s.encrypted { "yes" } else { "no" };
    let _ = writeln!(out, "Encrypted: {yes_no}");
    for (_, label, value) in &s.metadata {
        let _ = writeln!(out, "{label}: {}", printable(value));
    }
    for (label, n) in [
        ("Form fields", s.fields),
        ("Signature fields", s.signatures),
        ("Attachments", s.attachments),
        ("Bookmarks", s.bookmarks),
    ] {
        let _ = writeln!(out, "{label}: {n}");
    }
    out
}

fn as_json(s: &Summary) -> String {
    let pages: Vec<Value> = (1..)
        .zip(&s.pages)
        .map(|(page, (width, height))| json!({"page": page, "width": width, "height": height}))
        .collect();
    let metadata: Map<String, Value> = s
        .metadata
        .iter()
        .map(|(key, _, value)| ((*key).to_owned(), Value::from(value.as_str())))
        .collect();
    let value = json!({
        "pageCount": s.pages.len(),
        "pages": pages,
        "encrypted": s.encrypted,
        "metadata": metadata,
        "formFields": s.fields,
        "signatureFields": s.signatures,
        "attachments": s.attachments,
        "bookmarks": s.bookmarks,
    });
    format!("{value}\n")
}
