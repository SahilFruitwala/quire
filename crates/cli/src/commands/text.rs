//! `text`.

use std::path::Path;

use quire_pdf::{TextOptions, TextPage};

use crate::args::{Text, TextFormat};
use crate::error::{Context, Result, Status};
use crate::io::{self, Input, Session};
use crate::pages;

pub fn run(session: &Session, args: &Text) -> Result<Status> {
    let output = args.report.output.as_deref();
    if let Some(output) = output {
        session.check_output(output, &[&args.input])?;
    }
    let input = session.open(&args.input)?;
    let mut extracted = Vec::new();
    for i in pages::select(&input, args.pages.pages.as_deref())? {
        let page = input
            .doc
            .page_text(i, &TextOptions::default())
            .context(&format!("{}: page {}", input.name, i + 1))?;
        extracted.push((i + 1, page));
    }
    let out = match args.format {
        TextFormat::Text => plain(&extracted),
        TextFormat::Html => html(&input, &args.input, &extracted),
        TextFormat::Json => json(&extracted),
    };
    session.warnings(&input.name, &input.doc);
    io::write_report(output, &out)?;
    Ok(Status::Success)
}

fn plain(pages: &[(usize, TextPage)]) -> String {
    let texts: Vec<String> = pages.iter().map(|(_, p)| p.text()).collect();
    texts.join("\u{c}")
}

fn html(input: &Input, path: &Path, pages: &[(usize, TextPage)]) -> String {
    let title = path
        .file_name()
        .filter(|_| !io::is_std(path))
        .map_or_else(|| input.name.clone(), |n| n.to_string_lossy().into_owned())
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let body: String = pages.iter().map(|(_, p)| p.to_html()).collect();
    format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>{title}</title>\n\
         </head>\n<body>\n{body}</body>\n</html>\n"
    )
}

fn json(pages: &[(usize, TextPage)]) -> String {
    let pages: Vec<String> = pages
        .iter()
        .map(|(number, p)| {
            // The engine writes an object; the page number goes in first.
            let page = p.to_json(false);
            let rest = page.strip_prefix('{').unwrap_or(&page);
            format!("{{\"page\":{number},{rest}")
        })
        .collect();
    format!("[{}]\n", pages.join(","))
}
