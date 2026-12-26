//! `merge`, `extract`, `split`, `delete` and `rotate`.

use std::path::{Path, PathBuf};

use quire_pdf::{Document, MergeInput, MergeOptions, SaveOptions, merge_with};

use super::render::numbered;
use crate::args::{Delete, Extract, Merge, Rotate, Split};
use crate::error::{Context, Error, Result, Status};
use crate::io::{self, Input, Session};
use crate::pages;

pub fn merge(session: &Session, args: &Merge) -> Result<Status> {
    let output = &args.output.output;
    let specs: Vec<(PathBuf, Option<String>)> =
        args.inputs.iter().map(|a| pages::split_suffix(a)).collect();
    let paths: Vec<&Path> = specs.iter().map(|(path, _)| path.as_path()).collect();
    session.check_output(output, &paths)?;

    let mut inputs = Vec::new();
    let mut selections = Vec::new();
    for (path, ranges) in &specs {
        let input = session.open(path)?;
        selections.push(pages::select(&input, ranges.as_deref())?);
        inputs.push(input);
    }
    let mut options = MergeOptions::default();
    if args.bookmarks {
        options.bookmarks = true;
        options.titles = paths.iter().map(|p| title(p)).collect();
    }
    let sources: Vec<MergeInput<'_>> = inputs
        .iter()
        .zip(&selections)
        .map(|(input, pages)| MergeInput {
            doc: &input.doc,
            pages: Some(pages),
        })
        .collect();
    let out_name = output.display().to_string();
    let merged = merge_with(&sources, &options).context(&out_name)?;
    let bytes = save_new(&merged, &out_name)?;
    for input in &inputs {
        session.warnings(&input.name, &input.doc);
    }
    session.warnings(&out_name, &merged);
    io::write_output(output, &bytes)?;
    session.encryption_note(&inputs);
    Ok(Status::Success)
}

/// The file name without its extension, as a bookmark's title.
fn title(path: &Path) -> Option<String> {
    let stem = path.file_stem().filter(|_| !io::is_std(path))?;
    Some(stem.to_string_lossy().into_owned())
}

fn save_new(doc: &Document, name: &str) -> Result<Vec<u8>> {
    doc.save(&SaveOptions::default()).context(name)
}

/// A new document of `pages` of `input`.
fn pick(input: &Input, pages: &[usize]) -> Result<Document> {
    let source = MergeInput {
        doc: &input.doc,
        pages: Some(pages),
    };
    merge_with(&[source], &MergeOptions::default()).context(&input.name)
}

pub fn extract(session: &Session, args: &Extract) -> Result<Status> {
    let output = &args.output.output;
    session.check_output(output, &[&args.input])?;
    let input = session.open(&args.input)?;
    let selected = pages::select(&input, Some(&args.ranges))?;
    let out_name = output.display().to_string();
    let picked = pick(&input, &selected)?;
    let bytes = save_new(&picked, &out_name)?;
    session.warnings(&input.name, &input.doc);
    session.warnings(&out_name, &picked);
    io::write_output(output, &bytes)?;
    session.encryption_note([&input]);
    Ok(Status::Success)
}

pub fn split(session: &Session, args: &Split) -> Result<Status> {
    let output = &args.output.output;
    if io::is_std(output) {
        return Err(Error::new(
            "split writes several files; it can't use stdout",
        ));
    }
    let input = session.open(&args.input)?;
    let selected = pages::select(&input, None)?;
    let every = usize::try_from(args.every).unwrap_or(usize::MAX);
    let parts = selected.chunks(every);
    let width = parts.len().to_string().len();

    let mut files = Vec::new();
    for (number, part) in (1..).zip(parts) {
        let name = numbered(output, number, width)?;
        session.check_output(&name, &[&args.input])?;
        let out_name = name.display().to_string();
        let picked = pick(&input, part)?;
        let bytes = save_new(&picked, &out_name)?;
        session.warnings(&out_name, &picked);
        files.push((name, bytes));
    }
    session.warnings(&input.name, &input.doc);
    for (name, bytes) in &files {
        io::write_output(name, bytes)?;
    }
    session.encryption_note([&input]);
    Ok(Status::Success)
}

pub fn delete(session: &Session, args: &Delete) -> Result<Status> {
    let output = &args.output.output;
    session.check_output(output, &[&args.input])?;
    let mut input = session.open(&args.input)?;
    let selected = pages::select(&input, Some(&args.ranges))?;
    input.doc.delete_pages(&selected).context(&input.name)?;
    session.save(&input, &SaveOptions::default(), output)?;
    Ok(Status::Success)
}

pub fn rotate(session: &Session, args: &Rotate) -> Result<Status> {
    let output = &args.output.output;
    session.check_output(output, &[&args.input])?;
    let mut input = session.open(&args.input)?;
    let selected = pages::select(&input, args.pages.pages.as_deref())?;
    input
        .doc
        .rotate_pages(&selected, args.degrees)
        .context(&input.name)?;
    session.save(&input, &SaveOptions::default(), output)?;
    Ok(Status::Success)
}
