//! `to-docx`.

use quire_pdf::{DocxLayout, DocxMode, DocxOptions};

use crate::args::{Layout, ToDocx};
use crate::error::{Context, Result, Status};
use crate::io::{self, Session};
use crate::pages;

pub fn run(session: &Session, args: &ToDocx) -> Result<Status> {
    let output = &args.output.output;
    session.check_output(output, &[&args.input])?;
    let input = session.open(&args.input)?;
    let defaults = DocxLayout::default();
    let options = DocxOptions {
        layout: DocxLayout {
            mode: match args.mode {
                Layout::Auto => DocxMode::Auto,
                Layout::Flow => DocxMode::Flow,
                Layout::Fixed => DocxMode::Fixed,
            },
            page_breaks: !args.no_page_breaks,
            headers: !args.no_headers,
            borderless: args.borderless,
            picture_dpi: args.dpi.unwrap_or(defaults.picture_dpi),
            keep_fonts: args.keep_fonts,
        },
        pages: match args.pages.pages.as_deref() {
            Some(ranges) => Some(pages::select(&input, Some(ranges))?),
            None => None,
        },
        ..DocxOptions::default()
    };
    let docx = input.doc.to_docx(&options).context(&input.name)?;
    session.warnings(&input.name, &input.doc);
    for w in &docx.warnings {
        session.note(format_args!(
            "{}: page {}: warning: {}",
            input.name,
            w.page.saturating_add(1),
            w.message
        ));
    }
    io::write_output(output, &docx.data)?;
    Ok(Status::Success)
}
