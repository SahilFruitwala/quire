//! One function per command.

mod compress;
mod convert;
mod docx;
mod forms;
mod info;
mod matches;
mod organise;
mod redact;
mod render;
mod search;
mod security;
mod text;
mod verify;

use crate::args::{Cli, Command};
use crate::error::{Result, Status};
use crate::io::Session;

pub fn run(cli: Cli) -> Result<Status> {
    let session = Session::new(&cli.global)?;
    let s = &session;
    match &cli.command {
        Command::Info(a) => info::run(s, a),
        Command::Text(a) => text::run(s, a),
        Command::Search(a) => search::run(s, a),
        Command::Render(a) => render::run(s, a),
        Command::Merge(a) => organise::merge(s, a),
        Command::Extract(a) => organise::extract(s, a),
        Command::Split(a) => organise::split(s, a),
        Command::Delete(a) => organise::delete(s, a),
        Command::Rotate(a) => organise::rotate(s, a),
        Command::Compress(a) => compress::run(s, a),
        Command::Encrypt(a) => security::encrypt(s, a),
        Command::Decrypt(a) => security::decrypt(s, a),
        Command::Redact(a) => redact::run(s, a),
        Command::Verify(a) => verify::run(s, a),
        Command::Fields(a) => forms::fields(s, a),
        Command::Fill(a) => forms::fill(s, a),
        Command::FromImages(a) => convert::from_images(s, a),
        Command::Repair(a) => convert::repair(s, a),
        Command::ToDocx(a) => docx::run(s, a),
    }
}
