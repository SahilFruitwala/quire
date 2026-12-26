//! What a command can come to.

use std::fmt;

/// How a command that ran to the end answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Exit code 0.
    Success,
    /// Exit code 1: the answer is no.
    Negative,
}

/// A message for the user (without the `quire: ` prefix). Exit code 2.
#[derive(Debug)]
pub struct Error(String);

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn new(message: impl Into<String>) -> Error {
        Error(message.into())
    }

    /// An error about `name`, usually a file.
    pub fn about(name: &str, message: impl fmt::Display) -> Error {
        Error(format!("{name}: {message}"))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Say which file an engine or I/O error is about.
pub trait Context<T> {
    fn context(self, name: &str) -> Result<T>;
}

impl<T> Context<T> for quire_pdf::Result<T> {
    fn context(self, name: &str) -> Result<T> {
        // The message alone: `Display` adds the error kind in Rust's words.
        self.map_err(|e| Error::about(name, e.message()))
    }
}

impl<T> Context<T> for std::io::Result<T> {
    fn context(self, name: &str) -> Result<T> {
        self.map_err(|e| Error::about(name, e))
    }
}
