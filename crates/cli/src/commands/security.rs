//! `encrypt` and `decrypt`.

use std::path::Path;

use quire_pdf::{EncryptMethod, Encryption, Permissions, SaveOptions};

use crate::args::{Decrypt, Deny, Encrypt};
use crate::error::{Context, Error, Result, Status};
use crate::io::{self, Session, read_password};

pub fn encrypt(session: &Session, args: &Encrypt) -> Result<Status> {
    let output = &args.output.output;
    let files = [&args.user_password_file, &args.owner_password_file];
    let mut inputs: Vec<&Path> = vec![&args.input];
    inputs.extend(files.into_iter().flatten().map(|p| p.as_path()));
    session.check_output(output, &inputs)?;

    let user = password(&args.user_password, args.user_password_file.as_deref())?;
    let owner = password(&args.owner_password, args.owner_password_file.as_deref())?;
    if owner.as_deref() == Some("") {
        return Err(Error::new("the owner password is empty"));
    }
    let user = user.unwrap_or_default();
    if user.is_empty() && owner.is_none() {
        return Err(Error::new("the password is empty"));
    }
    // With no owner password of its own, the user password has full access.
    if !args.deny.is_empty() && owner.as_ref().is_none_or(|o| *o == user) {
        return Err(Error::new(
            "--deny needs an owner password that differs from the user password",
        ));
    }
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).map_err(|e| Error::new(format!("no random numbers: {e}")))?;

    let input = session.open(&args.input)?;
    let options = SaveOptions {
        encrypt: Some(Encryption {
            method: if args.aes128 {
                EncryptMethod::Aes128
            } else {
                EncryptMethod::Aes256
            },
            user_password: user,
            owner_password: owner,
            permissions: permissions(&args.deny),
            seed,
        }),
        ..SaveOptions::default()
    };
    let bytes = input.doc.save(&options).context(&input.name)?;
    session.warnings(&input.name, &input.doc);
    io::write_output(output, &bytes)?;
    Ok(Status::Success)
}

fn password(given: &Option<String>, file: Option<&Path>) -> Result<Option<String>> {
    match file {
        Some(file) => read_password(file).map(Some),
        None => Ok(given.clone()),
    }
}

fn permissions(deny: &[Deny]) -> Permissions {
    let mut p = Permissions::default();
    for denied in deny {
        match denied {
            Deny::Print => {
                p.print = false;
                p.print_high_quality = false;
            }
            Deny::Modify => p.modify = false,
            Deny::Copy => p.copy = false,
            Deny::Annotate => p.annotate = false,
            Deny::FillForms => p.fill_forms = false,
            Deny::Assemble => p.assemble = false,
        }
    }
    p
}

pub fn decrypt(session: &Session, args: &Decrypt) -> Result<Status> {
    let output = &args.output.output;
    session.check_output(output, &[&args.input])?;
    let input = session.open(&args.input)?;
    let bytes = input
        .doc
        .save(&SaveOptions::default())
        .context(&input.name)?;
    session.warnings(&input.name, &input.doc);
    io::write_output(output, &bytes)?;
    if !input.doc.was_encrypted() {
        session.note(format_args!("note: {} was not encrypted", input.name));
    }
    Ok(Status::Success)
}
