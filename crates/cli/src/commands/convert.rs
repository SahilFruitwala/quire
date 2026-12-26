//! `from-images` and `repair`.

use std::path::Path;

use quire_pdf::{ImagesOptions, OpenOptions, PageSize, SaveOptions, images_to_pdf};

use crate::args::{FromImages, Paper, Repair};
use crate::error::{Context, Error, Result, Status};
use crate::io::{self, Session};
use crate::show::count;

pub fn from_images(session: &Session, args: &FromImages) -> Result<Status> {
    let output = &args.output.output;
    let paths: Vec<&Path> = args.images.iter().map(|p| p.as_path()).collect();
    session.check_output(output, &paths)?;
    let images = paths
        .iter()
        .map(|path| session.read(path))
        .collect::<Result<Vec<_>>>()?;
    let options = ImagesOptions {
        page: match args.page_size {
            Paper::Image => PageSize::Image,
            Paper::A4 => PageSize::Fit {
                width: 595.276,
                height: 841.89,
            },
            Paper::Letter => PageSize::Fit {
                width: 612.0,
                height: 792.0,
            },
        },
        margin: args.margin,
        dpi: args.dpi,
    };
    let images: Vec<&[u8]> = images.iter().map(Vec::as_slice).collect();
    let out_name = output.display().to_string();
    let doc = images_to_pdf(&images, &options, OpenOptions::default())
        .map_err(|e| image_error(&paths, &out_name, e.message()))?;
    let bytes = doc.save(&SaveOptions::default()).context(&out_name)?;
    session.warnings(&out_name, &doc);
    io::write_output(output, &bytes)?;
    Ok(Status::Success)
}

/// The engine names a bad input `image N`; name its file instead.
fn image_error(paths: &[&Path], output: &str, message: &str) -> Error {
    let named = message
        .strip_prefix("image ")
        .and_then(|rest| rest.split_once(": "))
        .and_then(|(n, why)| {
            let index = n.parse::<usize>().ok()?.checked_sub(1)?;
            Some((io::input_name(paths.get(index)?), why))
        });
    match named {
        Some((name, why)) => Error::about(&name, why),
        None => Error::about(output, message),
    }
}

pub fn repair(session: &Session, args: &Repair) -> Result<Status> {
    let output = &args.output.output;
    session.check_output(output, &[&args.input])?;
    let input = session.open(&args.input)?;
    let bytes = input
        .doc
        .save(&SaveOptions::default())
        .context(&input.name)?;
    session.warnings(&input.name, &input.doc);
    io::write_output(output, &bytes)?;
    let repaired: usize = input
        .doc
        .warning_counts()
        .iter()
        .filter(|(code, _)| !code.is_notice())
        .map(|(_, n)| n)
        .sum();
    if repaired == 0 {
        session.note(format_args!("{}: nothing needed repair", input.name));
    } else {
        let problems = count(repaired, "problem");
        session.note(format_args!("{}: repaired {problems}", input.name));
    }
    session.encryption_note([&input]);
    Ok(Status::Success)
}
