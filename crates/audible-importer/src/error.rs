//! Typed decode and encode failures, located by file offset.

use crate::layout::file_of;
use std::fmt;

/// What is wrong at a location.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Problem {
    /// A pointer outside the window the game reads it through.
    PointerOutsideWindow {
        /// The pointer.
        pointer: u16,
    },
    /// Pointers that must ascend do not.
    NotIncreasing {
        /// Earlier pointer.
        previous: u16,
        /// Later pointer.
        next: u16,
    },
    /// A value outside its field's range.
    OutOfRange {
        /// Value found.
        found: u32,
        /// Largest allowed.
        max: u32,
    },
    /// A jersey byte that is not two BCD digits.
    Bcd {
        /// The byte.
        byte: u8,
    },
    /// A name byte outside `A-Z a-z space .`, or no uppercase letter to
    /// split first from last name.
    Name {
        /// Why.
        reason: &'static str,
    },
    /// Copies of one value disagree (another copy at `other`, a file offset).
    SitesDisagree {
        /// File offset of the disagreeing copy.
        other: usize,
    },
    /// Code does not have the instruction shape the field is read from.
    Code {
        /// The shape expected.
        expected: &'static str,
    },
    /// A script pool entry is partly unused (some pointers `0xFFFF`).
    PartialScript,
    /// A menu play names a script the pool does not define.
    UndefinedScript {
        /// The id.
        id: u8,
    },
    /// A location past the image.
    OutOfImage,
    /// A record does not fit its region.
    Overflow {
        /// Bytes needed.
        needed: usize,
        /// Bytes available.
        available: usize,
    },
    /// A value the layout cannot store.
    NotEncodable {
        /// Why.
        reason: String,
    },
}

/// A decode or encode failure: which table, where, and what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutError {
    /// The table being read or written.
    pub table: &'static str,
    /// PRG offset of the failing value.
    pub prg: usize,
    /// What is wrong.
    pub problem: Problem,
}

impl LayoutError {
    /// A failure in `table` at PRG offset `prg`.
    #[must_use]
    pub const fn new(table: &'static str, prg: usize, problem: Problem) -> Self {
        Self {
            table,
            prg,
            problem,
        }
    }
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} at file offset {:#07x}: ",
            self.table,
            file_of(self.prg)
        )?;
        match &self.problem {
            Problem::PointerOutsideWindow { pointer } => {
                write!(f, "pointer {pointer:#06x} is outside its bank window")
            }
            Problem::NotIncreasing { previous, next } => {
                write!(f, "pointer {next:#06x} does not follow {previous:#06x}")
            }
            Problem::OutOfRange { found, max } => write!(f, "{found} is above the maximum {max}"),
            Problem::Bcd { byte } => write!(f, "jersey byte {byte:#04x} is not two BCD digits"),
            Problem::Name { reason } => write!(f, "name record: {reason}"),
            Problem::SitesDisagree { other } => {
                write!(f, "disagrees with its copy at file offset {other:#07x}")
            }
            Problem::Code { expected } => write!(f, "code is not {expected}"),
            Problem::PartialScript => f.write_str("script entry is partly unused"),
            Problem::UndefinedScript { id } => write!(f, "script id {id} is not defined"),
            Problem::OutOfImage => f.write_str("outside the image"),
            Problem::Overflow { needed, available } => {
                write!(f, "needs {needed} bytes, {available} available")
            }
            Problem::NotEncodable { reason } => write!(f, "cannot be stored: {reason}"),
        }
    }
}

impl std::error::Error for LayoutError {}

/// Bounds-checked reads of PRG.
pub(crate) struct Reader<'a> {
    pub(crate) prg: &'a [u8],
    pub(crate) table: &'static str,
}

impl<'a> Reader<'a> {
    pub(crate) const fn new(prg: &'a [u8], table: &'static str) -> Self {
        Self { prg, table }
    }

    pub(crate) fn fail(&self, prg: usize, problem: Problem) -> LayoutError {
        LayoutError::new(self.table, prg, problem)
    }

    pub(crate) fn bytes(&self, at: usize, len: usize) -> Result<&'a [u8], LayoutError> {
        at.checked_add(len)
            .and_then(|end| self.prg.get(at..end))
            .ok_or_else(|| self.fail(at, Problem::OutOfImage))
    }

    pub(crate) fn byte(&self, at: usize) -> Result<u8, LayoutError> {
        self.bytes(at, 1).map(|b| b[0])
    }

    pub(crate) fn word(&self, at: usize) -> Result<u16, LayoutError> {
        self.bytes(at, 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }

    /// A byte that must not exceed `max`.
    pub(crate) fn capped(&self, at: usize, max: u8) -> Result<u8, LayoutError> {
        let v = self.byte(at)?;
        if v > max {
            return Err(self.fail(
                at,
                Problem::OutOfRange {
                    found: v.into(),
                    max: max.into(),
                },
            ));
        }
        Ok(v)
    }
}

/// Bounds-checked writes of PRG.
pub(crate) struct Writer<'a> {
    pub(crate) prg: &'a mut [u8],
    pub(crate) table: &'static str,
}

impl<'a> Writer<'a> {
    pub(crate) fn new(prg: &'a mut [u8], table: &'static str) -> Self {
        Self { prg, table }
    }

    pub(crate) fn fail(&self, prg: usize, problem: Problem) -> LayoutError {
        LayoutError::new(self.table, prg, problem)
    }

    pub(crate) fn put(&mut self, at: usize, bytes: &[u8]) -> Result<(), LayoutError> {
        let table = self.table;
        at.checked_add(bytes.len())
            .and_then(|end| self.prg.get_mut(at..end))
            .ok_or(LayoutError::new(table, at, Problem::OutOfImage))?
            .copy_from_slice(bytes);
        Ok(())
    }

    pub(crate) fn word(&mut self, at: usize, value: u16) -> Result<(), LayoutError> {
        self.put(at, &value.to_le_bytes())
    }

    /// A value that must fit `max` (a nibble, a palette index...).
    pub(crate) fn check(&self, at: usize, value: u32, max: u32) -> Result<u8, LayoutError> {
        if value > max {
            return Err(self.fail(at, Problem::OutOfRange { found: value, max }));
        }
        u8::try_from(value).map_err(|_| self.fail(at, Problem::OutOfRange { found: value, max }))
    }
}
