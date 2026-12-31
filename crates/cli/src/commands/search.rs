//! `search`.

use std::fmt::Write;

use quire_pdf::{Rect, SearchOptions, TextLine, TextOptions};
use serde_json::{Value, json};

use super::matches;
use crate::args::Search;
use crate::error::{Context, Error, Result, Status};
use crate::io::{self, Session};
use crate::pages;
use crate::show::{num, printable, round2};

struct Match {
    /// 1-based.
    page: usize,
    /// One box per line the match is on, or more where a line mixes directions.
    boxes: Vec<Rect>,
    /// The line it starts on.
    line: String,
}

pub fn run(session: &Session, args: &Search) -> Result<Status> {
    if args.query.trim().is_empty() {
        return Err(Error::new("the text to search for is empty"));
    }
    let output = args.report.output.as_deref();
    if let Some(output) = output {
        session.check_output(output, &[&args.input])?;
    }
    let input = session.open(&args.input)?;
    let options = SearchOptions {
        case_sensitive: args.case_sensitive,
    };
    let mut found = Vec::new();
    for i in pages::unique(pages::select(&input, args.pages.pages.as_deref())?) {
        let page = input
            .doc
            .page_text(i, &TextOptions::default())
            .context(&format!("{}: page {}", input.name, i + 1))?;
        let lines: Vec<&TextLine> = page.lines().collect();
        for runs in matches::find(&page, &lines, &args.query, &options) {
            let line = runs
                .first()
                .and_then(|r| r.at)
                .and_then(|(line, ..)| lines.get(line));
            found.push(Match {
                page: i + 1,
                boxes: runs.iter().map(|r| r.bbox).collect(),
                line: line.map(|l| l.text()).unwrap_or_default(),
            });
        }
    }
    session.warnings(&input.name, &input.doc);
    let report = if args.json {
        as_json(&found)
    } else {
        as_text(&found)
    };
    io::write_report(output, &report)?;
    Ok(if found.is_empty() {
        Status::Negative
    } else {
        Status::Success
    })
}

/// Each box as `redact --area` takes it, then the line's text.
fn as_text(found: &[Match]) -> String {
    let mut out = String::new();
    for m in found {
        let boxes: Vec<String> = m
            .boxes
            .iter()
            .map(|b| {
                let [x0, y0, x1, y1] = [b.x0, b.y0, b.x1, b.y1].map(num);
                format!("{}:{x0},{y0},{x1},{y1}", m.page)
            })
            .collect();
        // Writing to a `String` can't fail.
        let _ = writeln!(out, "{}\t{}", boxes.join(" "), printable(&m.line));
    }
    out
}

fn as_json(found: &[Match]) -> String {
    let matches: Vec<Value> = found
        .iter()
        .map(|m| {
            let boxes: Vec<[f64; 4]> = m
                .boxes
                .iter()
                .map(|b| [b.x0, b.y0, b.x1, b.y1].map(round2))
                .collect();
            json!({"page": m.page, "boxes": boxes, "text": m.line})
        })
        .collect();
    format!("{}\n", Value::from(matches))
}
