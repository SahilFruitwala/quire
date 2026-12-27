//! Reading inputs, writing outputs and talking on stderr.

use std::cell::Cell;
use std::fmt::Display;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use quire_pdf::{Document, ErrorKind, OpenOptions, SaveOptions, WarningCode};

use crate::args::Global;
use crate::error::{Context, Error, Result};
use crate::show::printable;

/// Write a `quire: ` line to stderr.
pub fn say(message: impl Display) {
    // Nothing to do if stderr is gone; `eprintln!` would panic.
    let _ = writeln!(io::stderr(), "quire: {message}");
}

/// The global options and what they apply to.
pub struct Session {
    password: Option<String>,
    password_file: Option<PathBuf>,
    quiet: bool,
    stdin_used: Cell<bool>,
}

/// An opened input document.
pub struct Input {
    /// The file's name for messages.
    pub name: String,
    /// The file's size in bytes.
    pub len: usize,
    pub doc: Document,
}

/// `-` means stdin or stdout.
pub fn is_std(path: &Path) -> bool {
    path.as_os_str() == "-"
}

pub fn input_name(path: &Path) -> String {
    if is_std(path) {
        "stdin".to_owned()
    } else {
        path.display().to_string()
    }
}

impl Session {
    pub fn new(global: &Global) -> Result<Session> {
        let password = match (&global.password, &global.password_file) {
            (Some(_), Some(_)) => {
                return Err(Error::new("use --password or --password-file, not both"));
            }
            (Some(password), None) => Some(password.clone()),
            (None, Some(file)) => Some(read_password(file)?),
            (None, None) => None,
        };
        Ok(Session {
            password,
            password_file: global.password_file.clone(),
            quiet: global.quiet,
            stdin_used: Cell::new(false),
        })
    }

    pub fn password(&self) -> Option<String> {
        self.password.clone()
    }

    /// The whole of `path`, or of stdin.
    pub fn read(&self, path: &Path) -> Result<Vec<u8>> {
        let name = input_name(path);
        if !is_std(path) {
            return fs::read(path).context(&name);
        }
        if self.stdin_used.replace(true) {
            return Err(Error::new("stdin can only be read once"));
        }
        let mut data = Vec::new();
        io::stdin().lock().read_to_end(&mut data).context(&name)?;
        Ok(data)
    }

    pub fn open(&self, path: &Path) -> Result<Input> {
        let data = self.read(path)?;
        self.open_bytes(input_name(path), data)
    }

    pub fn open_bytes(&self, name: String, data: Vec<u8>) -> Result<Input> {
        let len = data.len();
        let opts = OpenOptions {
            password: self.password(),
            ..OpenOptions::default()
        };
        match Document::open(data, opts) {
            Ok(doc) => Ok(Input { name, len, doc }),
            Err(e) => Err(self.open_error(&name, &e)),
        }
    }

    /// An error from opening `name`; a password error says how to give one.
    pub fn open_error(&self, name: &str, e: &quire_pdf::Error) -> Error {
        if e.kind != ErrorKind::Password {
            return Error::about(name, e.message());
        }
        let what = if self.password.is_some() {
            "wrong password"
        } else {
            "the file is encrypted and needs a password"
        };
        Error::about(
            name,
            format_args!("{what}; give it with --password-file FILE or --password PW"),
        )
    }

    /// Refuse an output that is one of the inputs.
    pub fn check_output(&self, output: &Path, inputs: &[&Path]) -> Result<()> {
        if is_std(output) {
            return Ok(());
        }
        let inputs = inputs.iter().copied().chain(self.password_file.as_deref());
        for input in inputs.filter(|p| !is_std(p)) {
            if same_file(output, input) {
                return Err(Error::about(
                    &output.display().to_string(),
                    "the output is one of the inputs; choose another name",
                ));
            }
        }
        Ok(())
    }

    /// Print what the engine recovered from, one line per kind.
    pub fn warnings(&self, name: &str, doc: &Document) {
        if self.quiet {
            return;
        }
        let warnings = doc.warnings();
        for (code, count) in doc.warning_counts() {
            // The encryption note says this in the tool's own terms.
            if code == WarningCode::Decrypted {
                continue;
            }
            let Some(first) = warnings.iter().find(|w| w.code == code) else {
                continue;
            };
            let message = printable(&first.msg);
            match count.saturating_sub(1) {
                0 => say(format_args!("{name}: warning: {message}")),
                more => say(format_args!(
                    "{name}: warning: {message} (and {more} more like this)"
                )),
            }
        }
    }

    /// Something worth knowing, left out with `--quiet`.
    pub fn note(&self, message: impl Display) {
        if !self.quiet {
            say(message);
        }
    }

    /// Say so when an encrypted input was written back without encryption.
    pub fn encryption_note<'a>(&self, inputs: impl IntoIterator<Item = &'a Input>) {
        if inputs.into_iter().any(|i| i.doc.was_encrypted()) {
            self.note("note: the output is not encrypted; use \"quire encrypt\" to protect it");
        }
    }

    /// Save the edited `input` to `output`, unencrypted.
    pub fn save(&self, input: &Input, opts: &SaveOptions, output: &Path) -> Result<()> {
        let bytes = input.doc.save(opts).context(&input.name)?;
        self.warnings(&input.name, &input.doc);
        write_output(output, &bytes)?;
        self.encryption_note([input]);
        Ok(())
    }
}

/// The first line of a password file.
pub fn read_password(path: &Path) -> Result<String> {
    let name = path.display().to_string();
    let data = fs::read(path).context(&name)?;
    let line = data.split(|&b| b == b'\n').next().unwrap_or_default();
    let line = std::str::from_utf8(line)
        .map_err(|_| Error::about(&name, "the password is not valid UTF-8"))?;
    Ok(line.trim_end_matches('\r').to_owned())
}

fn same_file(a: &Path, b: &Path) -> bool {
    let canonical = (fs::canonicalize(a), fs::canonicalize(b));
    matches!(canonical, (Ok(a), Ok(b)) if a == b) || same_inode(a, b)
}

/// Hard links have different paths but are the same file.
#[cfg(unix)]
fn same_inode(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    matches!(
        (fs::metadata(a), fs::metadata(b)),
        (Ok(a), Ok(b)) if a.dev() == b.dev() && a.ino() == b.ino()
    )
}

#[cfg(windows)]
fn same_inode(a: &Path, b: &Path) -> bool {
    same_file::is_same_file(a, b).unwrap_or(false)
}

#[cfg(not(any(unix, windows)))]
fn same_inode(_: &Path, _: &Path) -> bool {
    false
}

/// Write `bytes` to `path`, or to stdout for `-`.
pub fn write_output(path: &Path, bytes: &[u8]) -> Result<()> {
    if is_std(path) {
        write_stdout(bytes)
    } else {
        fs::write(path, bytes).context(&path.display().to_string())
    }
}

/// Write to `output` when given, else to stdout.
pub fn write_report(output: Option<&Path>, text: &str) -> Result<()> {
    match output {
        Some(path) => write_output(path, text.as_bytes()),
        None => write_stdout(text.as_bytes()),
    }
}

fn write_stdout(bytes: &[u8]) -> Result<()> {
    let mut out = io::stdout().lock();
    match out.write_all(bytes).and_then(|()| out.flush()) {
        // The reader has had enough, as in `quire text a.pdf | head -1`.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result.context("stdout"),
    }
}
