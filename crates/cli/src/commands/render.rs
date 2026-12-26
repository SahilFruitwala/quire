//! `render`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use quire_pdf::render::VectorOptions;
use quire_pdf::{PixelFormat, RenderCache, RenderOptions};

use crate::args::{ImageFormat, Render};
use crate::error::{Context, Error, Result, Status};
use crate::io::{self, Session};
use crate::pages;

pub fn run(session: &Session, args: &Render) -> Result<Status> {
    let output = &args.output.output;
    let format = format(args)?;
    check_options(args, format)?;
    let input = session.open(&args.input)?;
    let selected = pages::unique(pages::select(&input, args.pages.pages.as_deref())?);
    let count = input.doc.pages().context(&input.name)?.len();

    let names: Vec<PathBuf> = if let [_] = selected.as_slice() {
        vec![output.clone()]
    } else if io::is_std(output) {
        return Err(Error::new(
            "only one page can go to stdout; choose it with --pages",
        ));
    } else {
        let width = count.to_string().len();
        let names = selected.iter().map(|i| numbered(output, i + 1, width));
        names.collect::<Result<_>>()?
    };
    for name in &names {
        session.check_output(name, &[&args.input])?;
    }

    let mut options = RenderOptions::default();
    options.width = args.width;
    options.height = args.height;
    options.dpi = Some(args.dpi.unwrap_or(150.0));
    options.transparent = args.transparent;
    options.format = match (args.gray, args.transparent) {
        (true, true) => PixelFormat::GrayAlpha,
        (true, false) => PixelFormat::Gray,
        (false, true) => PixelFormat::Rgba,
        (false, false) => PixelFormat::Rgb,
    };
    // Pages are written as they are drawn: all of them may not fit in memory.
    let mut cache = RenderCache::new();
    for (&i, name) in selected.iter().zip(&names) {
        let page = format!("{}: page {}", input.name, i + 1);
        let bytes = if format == ImageFormat::Svg {
            let svg = input.doc.render_page_svg(i, &VectorOptions::default());
            svg.context(&page)?.into_bytes()
        } else {
            let pixels = input
                .doc
                .render_page_with(i, &options, &mut cache)
                .context(&page)?;
            if format == ImageFormat::Png {
                pixels.to_png()
            } else {
                pixels.to_jpeg(args.quality.unwrap_or(85)).context(&page)?
            }
        };
        io::write_output(name, &bytes)?;
    }
    session.warnings(&input.name, &input.doc);
    Ok(Status::Success)
}

/// `--format`, else what the output's extension says.
fn format(args: &Render) -> Result<ImageFormat> {
    if let Some(format) = args.format {
        return Ok(format);
    }
    let extension = args.output.output.extension().and_then(|e| e.to_str());
    match extension.map(str::to_ascii_lowercase).as_deref() {
        Some("png") => Ok(ImageFormat::Png),
        Some("jpg" | "jpeg") => Ok(ImageFormat::Jpeg),
        Some("svg") => Ok(ImageFormat::Svg),
        _ => Err(Error::new(
            "the output must end in .png, .jpg, .jpeg or .svg, or give --format",
        )),
    }
}

/// Refuse options the format would ignore.
fn check_options(args: &Render, format: ImageFormat) -> Result<()> {
    let svg = format == ImageFormat::Svg;
    let unused = [
        ("--dpi", svg && args.dpi.is_some()),
        ("--width", svg && args.width.is_some()),
        ("--height", svg && args.height.is_some()),
        ("--gray", svg && args.gray),
        (
            "--transparent",
            format != ImageFormat::Png && args.transparent,
        ),
        (
            "--quality",
            format != ImageFormat::Jpeg && args.quality.is_some(),
        ),
    ];
    match unused.iter().find(|(_, unused)| *unused) {
        Some((option, _)) => {
            let name = match format {
                ImageFormat::Png => "PNG",
                ImageFormat::Jpeg => "JPEG",
                ImageFormat::Svg => "SVG",
            };
            Err(Error::new(format!(
                "{option} does not apply to {name} output"
            )))
        }
        None => Ok(()),
    }
}

/// `out.png` for page 7 of 10 is `out-07.png`.
pub fn numbered(path: &Path, number: usize, width: usize) -> Result<PathBuf> {
    let Some(stem) = path.file_stem() else {
        return Err(Error::about(&path.display().to_string(), "not a file name"));
    };
    let mut name = OsString::from(stem);
    name.push(format!("-{number:0width$}"));
    if let Some(extension) = path.extension() {
        name.push(".");
        name.push(extension);
    }
    Ok(path.with_file_name(name))
}
