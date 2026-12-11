//! Located findings of Audible's own checks: decoding a composed document
//! into typed records, and the post-merge rules the kit cannot express.

use kit_diag::{Diagnostic, JsonPointer, Location};
use std::fmt;

/// One problem in a composed document, located by the pack file it lives in
/// and a JSON Pointer into that document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// The document's pack file (`rosters.json`, ...).
    pub file: &'static str,
    /// Where in the composed document.
    pub pointer: JsonPointer,
    /// What is wrong, and the limit it breaks.
    pub message: String,
}

impl Finding {
    /// A finding at `pointer` of `file`.
    #[must_use]
    pub fn new(file: &'static str, pointer: JsonPointer, message: impl Into<String>) -> Self {
        Self {
            file,
            pointer,
            message: message.into(),
        }
    }

    /// The same finding as a kit diagnostic (the pointer is into the
    /// composed document, which every pack layer contributed to).
    #[must_use]
    pub fn to_diagnostic(&self) -> Diagnostic {
        Diagnostic::error(
            format!("{}: {}", self.file, self.message),
            Some(Location::synthetic(self.pointer.clone())),
        )
    }
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}: {}", self.file, self.pointer, self.message)
    }
}
