//! `compress`.

use quire_pdf::{ImageOptions, SaveOptions, TargetOptions};

use crate::args::Compress;
use crate::error::{Context, Error, Result, Status};
use crate::io::{self, Session};

pub fn run(session: &Session, args: &Compress) -> Result<Status> {
    let output = &args.output.output;
    if args.gray && !args.lossy && args.max_size.is_none() {
        return Err(Error::new(
            "--gray re-encodes images, so it needs --lossy or --max-size",
        ));
    }
    session.check_output(output, &[&args.input])?;
    let input = session.open(&args.input)?;
    let mut save = SaveOptions {
        compress: true,
        subset_fonts: true,
        ..SaveOptions::default()
    };
    let (bytes, fit) = if let Some(target) = args.max_size {
        let options = TargetOptions {
            target,
            grayscale: args.gray,
            save,
        };
        let result = input.doc.save_to_target(&options).context(&input.name)?;
        (result.bytes, result.fit)
    } else {
        if args.lossy {
            let defaults = ImageOptions::default();
            save.images = Some(ImageOptions {
                quality: args.quality.unwrap_or(defaults.quality),
                max_dpi: args.dpi.or(defaults.max_dpi),
                grayscale: args.gray,
                ..defaults
            });
            save.grayscale_content = args.gray;
        }
        (input.doc.save(&save).context(&input.name)?, true)
    };
    session.warnings(&input.name, &input.doc);
    io::write_output(output, &bytes)?;
    session.note(format_args!(
        "{}: {} -> {} bytes ({})",
        input.name,
        input.len,
        bytes.len(),
        change(input.len, bytes.len())
    ));
    session.encryption_note([&input]);
    if fit {
        Ok(Status::Success)
    } else {
        // The reason for exit code 1, so `--quiet` does not hide it.
        io::say(format_args!(
            "{}: could not get down to the size asked for; wrote the smallest result",
            input.name
        ));
        Ok(Status::Negative)
    }
}

/// How `after` compares with `before`, in whole percent.
fn change(before: usize, after: usize) -> String {
    let word = match after.cmp(&before) {
        std::cmp::Ordering::Less => "smaller",
        std::cmp::Ordering::Greater => "larger",
        std::cmp::Ordering::Equal => return "same size".to_owned(),
    };
    let percent = before.abs_diff(after) as f64 * 100.0 / before.max(1) as f64;
    format!("{percent:.0}% {word}")
}
