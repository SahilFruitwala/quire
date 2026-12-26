//! `quire`: a command-line tool over the Quire PDF engine.

mod args;
mod commands;
mod error;
mod io;
mod pages;
mod show;

use std::process::ExitCode;

use clap::Parser;
use clap::error::ErrorKind;

use args::Cli;
use error::Status;

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => return usage(&e),
    };
    match commands::run(cli) {
        Ok(Status::Success) => ExitCode::SUCCESS,
        Ok(Status::Negative) => ExitCode::from(1),
        Err(e) => {
            io::say(e);
            ExitCode::from(2)
        }
    }
}

/// Print what clap has to say: help, the version or a usage error.
fn usage(e: &clap::Error) -> ExitCode {
    if e.use_stderr() && e.kind() != ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand {
        let text = e.render().to_string();
        let text = text.strip_prefix("error: ").unwrap_or(&text);
        io::say(text.trim_end());
    } else {
        // A closed pipe is no reason to complain.
        let _ = e.print();
    }
    if e.use_stderr() {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    }
}
