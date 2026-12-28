//! Errors, warnings and diagnostics (D14).

use std::collections::BTreeMap;
use std::fmt;

use crate::object::ObjId;

/// Result alias used throughout the engine.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Which resource limit was exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitKind {
    FileSize,
    ObjectCount,
    StreamDecoded,
    TotalDecoded,
    NestingDepth,
    ResolveDepth,
    XrefSections,
    Work,
}

/// Broad category of an [`Error`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Unrecoverable syntax problem (or any warning escalated by strict mode).
    Syntax,
    /// Cross-reference data could not be read or rebuilt.
    Xref,
    /// A feature the engine does not implement (e.g. a filter).
    Unsupported,
    /// The document is encrypted with a handler or method Quire does not
    /// support.
    Encrypted,
    /// The document is encrypted and the password (or the empty password)
    /// is wrong.
    Password,
    /// A configured resource limit was exceeded.
    Limit(LimitKind),
    /// The caller passed an invalid argument.
    InvalidArgument,
    /// An engine bug (should never happen).
    Internal,
}

/// The single engine error type.
#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub kind: ErrorKind,
    /// Warning code when this error is an escalated warning (strict mode).
    pub code: Option<WarningCode>,
    pub obj: Option<ObjId>,
    pub offset: Option<u64>,
    msg: Box<str>,
}

impl Error {
    pub fn new(kind: ErrorKind, msg: impl Into<Box<str>>) -> Self {
        Error {
            kind,
            code: None,
            obj: None,
            offset: None,
            msg: msg.into(),
        }
    }

    pub fn syntax(msg: impl Into<Box<str>>, offset: usize) -> Self {
        Error::new(ErrorKind::Syntax, msg).at(offset)
    }

    pub fn limit(kind: LimitKind, msg: impl Into<Box<str>>) -> Self {
        Error::new(ErrorKind::Limit(kind), msg)
    }

    #[must_use]
    pub fn at(mut self, offset: usize) -> Self {
        self.offset = Some(offset as u64);
        self
    }

    #[must_use]
    pub fn with_code(mut self, code: WarningCode) -> Self {
        self.code = Some(code);
        self
    }

    pub fn in_obj(mut self, obj: ObjId) -> Self {
        self.obj = Some(obj);
        self
    }

    pub fn message(&self) -> &str {
        &self.msg
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.kind)?;
        if let Some(code) = self.code {
            write!(f, " [{}]", code.as_str())?;
        }
        write!(f, ": {}", self.msg)?;
        if let Some(obj) = self.obj {
            write!(f, " (object {} {})", obj.num, obj.generation)?;
        }
        if let Some(offset) = self.offset {
            write!(f, " at byte {offset}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

/// Stable warning codes. The string form is part of the public API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WarningCode {
    UnterminatedString,
    UnterminatedHexString,
    BadHexDigit,
    BadNameEscape,
    BadNumber,
    UnterminatedArray,
    UnterminatedDict,
    NonNameKey,
    DuplicateKey,
    UnexpectedToken,
    MissingEndobj,
    StreamEol,
    BadLength,
    MissingEndstream,
    MissingHeader,
    HeaderOffset,
    BrokenXref,
    BadXrefEntry,
    XrefReconstructed,
    CorruptFlate,
    UnreadableObject,
    ReferenceCycle,
    GenerationMismatch,
    MissingMediaBox,
    BrokenPageTree,
    DroppedOutlines,
    DroppedAcroform,
    DroppedNames,
    DroppedStructTree,
    DroppedLinks,
    /// Annotations left out of an imposed document (D121).
    DroppedAnnotations,
    RenamedFields,
    RenamedAttachments,
    ClearedSignatures,
    Decrypted,
    /// An archive member that isn't a readable image (#143, D145).
    UnreadableImage,
    /// A render left text undrawn: its font isn't embedded (or can't be
    /// read) and no substitute has the characters (D66, D268).
    MissingFont,
}

impl WarningCode {
    // Out of line: the WASM build otherwise holds its table of names twice.
    #[inline(never)]
    pub fn as_str(self) -> &'static str {
        match self {
            WarningCode::UnterminatedString => "unterminated-string",
            WarningCode::UnterminatedHexString => "unterminated-hex-string",
            WarningCode::BadHexDigit => "bad-hex-digit",
            WarningCode::BadNameEscape => "bad-name-escape",
            WarningCode::BadNumber => "bad-number",
            WarningCode::UnterminatedArray => "unterminated-array",
            WarningCode::UnterminatedDict => "unterminated-dict",
            WarningCode::NonNameKey => "non-name-key",
            WarningCode::DuplicateKey => "duplicate-key",
            WarningCode::UnexpectedToken => "unexpected-token",
            WarningCode::MissingEndobj => "missing-endobj",
            WarningCode::StreamEol => "stream-eol",
            WarningCode::BadLength => "bad-length",
            WarningCode::MissingEndstream => "missing-endstream",
            WarningCode::MissingHeader => "missing-header",
            WarningCode::HeaderOffset => "header-offset",
            WarningCode::BrokenXref => "broken-xref",
            WarningCode::BadXrefEntry => "bad-xref-entry",
            WarningCode::XrefReconstructed => "xref-reconstructed",
            WarningCode::CorruptFlate => "corrupt-flate",
            WarningCode::UnreadableObject => "unreadable-object",
            WarningCode::ReferenceCycle => "reference-cycle",
            WarningCode::GenerationMismatch => "generation-mismatch",
            WarningCode::MissingMediaBox => "missing-mediabox",
            WarningCode::BrokenPageTree => "broken-page-tree",
            WarningCode::DroppedOutlines => "dropped-outlines",
            WarningCode::DroppedAcroform => "dropped-acroform",
            WarningCode::DroppedNames => "dropped-names",
            WarningCode::DroppedStructTree => "dropped-struct-tree",
            WarningCode::DroppedLinks => "dropped-links",
            WarningCode::DroppedAnnotations => "dropped-annotations",
            WarningCode::RenamedFields => "renamed-fields",
            WarningCode::RenamedAttachments => "renamed-attachments",
            WarningCode::ClearedSignatures => "cleared-signatures",
            WarningCode::Decrypted => "decrypted",
            WarningCode::UnreadableImage => "unreadable-image",
            WarningCode::MissingFont => "missing-font",
        }
    }

    /// Notices are informational and never escalate in strict mode.
    pub fn is_notice(self) -> bool {
        matches!(
            self,
            WarningCode::DroppedOutlines
                | WarningCode::DroppedAcroform
                | WarningCode::DroppedNames
                | WarningCode::DroppedStructTree
                | WarningCode::DroppedLinks
                | WarningCode::DroppedAnnotations
                | WarningCode::RenamedFields
                | WarningCode::RenamedAttachments
                | WarningCode::ClearedSignatures
                | WarningCode::Decrypted
                | WarningCode::MissingFont
        )
    }
}

/// A problem the lenient reader recovered from.
#[derive(Debug, Clone, PartialEq)]
pub struct Warning {
    pub code: WarningCode,
    pub obj: Option<ObjId>,
    pub offset: Option<u64>,
    pub msg: Box<str>,
}

impl Warning {
    /// A warning not tied to a byte offset.
    pub fn about(code: WarningCode, obj: Option<ObjId>, msg: impl Into<Box<str>>) -> Self {
        Warning {
            code,
            obj,
            offset: None,
            msg: msg.into(),
        }
    }

    pub fn new(code: WarningCode, offset: usize, msg: impl Into<Box<str>>) -> Self {
        Warning {
            code,
            obj: None,
            offset: Some(offset as u64),
            msg: msg.into(),
        }
    }
}

/// Collects warnings for one document and applies the strict-mode rule.
#[derive(Debug, Clone)]
pub struct Diagnostics {
    strict: bool,
    kept_per_code: usize,
    warnings: Vec<Warning>,
    counts: BTreeMap<WarningCode, usize>,
    /// A classic xref section marked object 0 in use. The reader treats it
    /// as free (§7.5.4), but pdf.js rejects such a section and everything
    /// older than it, so an update appended after it may be misread.
    pub(crate) object_zero_in_use: bool,
    /// Something was recovered from: a warning that is not a notice. A full
    /// save then mends damaged page content (D275).
    pub(crate) damaged: bool,
}

impl Diagnostics {
    pub fn new(strict: bool, kept_per_code: usize) -> Self {
        Diagnostics {
            strict,
            kept_per_code,
            warnings: Vec::new(),
            counts: BTreeMap::new(),
            object_zero_in_use: false,
            damaged: false,
        }
    }

    /// Record a warning, or fail with it in strict mode.
    pub fn warn(&mut self, w: Warning) -> Result<()> {
        if self.strict && !w.code.is_notice() {
            return Err(Error {
                kind: ErrorKind::Syntax,
                code: Some(w.code),
                obj: w.obj,
                offset: w.offset,
                msg: w.msg,
            });
        }
        self.damaged |= !w.code.is_notice();
        let count = self.counts.entry(w.code).or_insert(0);
        *count = count.saturating_add(1);
        if *count <= self.kept_per_code {
            self.warnings.push(w);
        }
        Ok(())
    }

    /// Fold warnings collected by a nested, short-lived `Diagnostics` into
    /// this one, keeping the per-code cap.
    pub fn merge(&mut self, other: Diagnostics) {
        self.damaged |= other.damaged;
        for (code, n) in other.counts {
            let count = self.counts.entry(code).or_insert(0);
            let before = *count;
            *count = count.saturating_add(n);
            let room = self.kept_per_code.saturating_sub(before);
            self.warnings.extend(
                other
                    .warnings
                    .iter()
                    .filter(|w| w.code == code)
                    .take(room)
                    .cloned(),
            );
        }
    }

    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// Total occurrences per code, including suppressed ones.
    pub fn counts(&self) -> &BTreeMap<WarningCode, usize> {
        &self.counts
    }

    pub fn is_strict(&self) -> bool {
        self.strict
    }
}

impl Default for Diagnostics {
    fn default() -> Self {
        Diagnostics::new(false, crate::Limits::default().max_warnings_per_code)
    }
}
