//! Byte-for-byte 8 KiB battery-backed `SaveRam` (`$6000..=$7FFF`) lockstep
//! verification on top of [`kit_oracle::verify`].

use std::fmt;

use audible_core::{SAVE_RAM_LEN, SaveClassifier, StartupCondition};
use kit_oracle::backend::SaveRam;
use kit_oracle::lockstep::{Position, RunError};
use kit_oracle::verify as kit_verify;

/// First difference between reference (`expected`) and candidate (`actual`)
/// battery-backed save RAM images.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveRamMismatch {
    /// One side reported `Some(save)` while the other reported `None`.
    Presence {
        /// Whether the reference reported save RAM.
        expected_present: bool,
        /// Whether the candidate reported save RAM.
        actual_present: bool,
    },
    /// Save RAM byte length differed or did not equal [`SAVE_RAM_LEN`].
    Length {
        /// Reference save RAM length.
        expected: usize,
        /// Candidate save RAM length.
        actual: usize,
    },
    /// First differing byte offset in the 8 KiB SRAM image.
    ///
    /// Raw save-RAM byte values are omitted so private save data cannot leak
    /// into logs or error diagnostics.
    Byte {
        /// Zero-based offset (`0..8192`, corresponding to `$6000 + offset`).
        offset: usize,
    },
    /// Optional [`SaveClassifier`] startup classification differed.
    Classification {
        /// Reference classification.
        expected: StartupCondition,
        /// Candidate classification.
        actual: StartupCondition,
    },
}

impl fmt::Display for SaveRamMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Presence {
                expected_present,
                actual_present,
            } => write!(
                f,
                "save RAM presence mismatch: expected present={expected_present}, actual present={actual_present}"
            ),
            Self::Length { expected, actual } => {
                write!(
                    f,
                    "save RAM length mismatch: expected {expected} bytes, actual {actual} bytes"
                )
            }
            Self::Byte { offset } => write!(
                f,
                "save RAM byte mismatch at offset {offset:#06x} (${:04x})",
                0x6000 + offset
            ),
            Self::Classification { expected, actual } => write!(
                f,
                "save classification mismatch: expected {expected:?}, actual {actual:?}"
            ),
        }
    }
}

fn map_mismatch(m: kit_verify::SaveRamMismatch<StartupCondition>) -> SaveRamMismatch {
    match m {
        kit_verify::SaveRamMismatch::Presence {
            expected_present,
            actual_present,
        } => SaveRamMismatch::Presence {
            expected_present,
            actual_present,
        },
        kit_verify::SaveRamMismatch::Length { expected, actual } => {
            SaveRamMismatch::Length { expected, actual }
        }
        kit_verify::SaveRamMismatch::Byte { offset } => SaveRamMismatch::Byte { offset },
        kit_verify::SaveRamMismatch::Classification { expected, actual } => {
            SaveRamMismatch::Classification { expected, actual }
        }
    }
}

/// Compares two optional 8 KiB battery-backed save RAM snapshots byte-for-byte.
///
/// Fails closed if either present image has length other than [`SAVE_RAM_LEN`].
#[must_use]
pub fn compare_save_ram(expected: Option<&[u8]>, actual: Option<&[u8]>) -> Option<SaveRamMismatch> {
    kit_verify::compare_save_ram(expected, actual, Some(SAVE_RAM_LEN)).map(|m| match m {
        kit_verify::SaveRamMismatch::Presence {
            expected_present,
            actual_present,
        } => SaveRamMismatch::Presence {
            expected_present,
            actual_present,
        },
        kit_verify::SaveRamMismatch::Length { expected, actual } => {
            SaveRamMismatch::Length { expected, actual }
        }
        kit_verify::SaveRamMismatch::Byte { offset } => SaveRamMismatch::Byte { offset },
        kit_verify::SaveRamMismatch::Classification { .. } => unreachable!("no classifier"),
    })
}

/// Failure during `SaveRam` observation or comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveObserveError<RE, CE> {
    /// Reading reference save RAM failed.
    ReferenceSaveRam(RE),
    /// Reading candidate save RAM failed.
    CandidateSaveRam(CE),
    /// First byte, length, presence, or classification mismatch.
    Mismatch(SaveRamMismatch),
}

impl<RE: fmt::Display, CE: fmt::Display> fmt::Display for SaveObserveError<RE, CE> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReferenceSaveRam(err) => write!(f, "reference save_ram failed: {err}"),
            Self::CandidateSaveRam(err) => write!(f, "candidate save_ram failed: {err}"),
            Self::Mismatch(mismatch) => mismatch.fmt(f),
        }
    }
}

impl<RE: std::error::Error, CE: std::error::Error> std::error::Error for SaveObserveError<RE, CE> {}

/// Error returned by [`verify_save_ram`].
pub type SaveVerifyError<RE, CE> = RunError<RE, CE, SaveObserveError<RE, CE>>;

/// Summary returned when every `SaveRam` observation matches byte-for-byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveRamVerified {
    /// Final verified lockstep position.
    pub position: Position,
    /// Lowercase SHA-256 of the final 8 KiB SRAM image, or `None` if absent.
    pub final_sha256: Option<String>,
    /// Final [`StartupCondition`] when a [`SaveClassifier`] was supplied.
    pub final_classification: Option<StartupCondition>,
}

/// Verifies byte-for-byte 8 KiB [`SaveRam`] equality at every host boundary in
/// `inputs`, optionally asserting identical [`SaveClassifier`] classification.
///
/// # Errors
///
/// Stops immediately on the first save RAM mismatch or backend error.
pub fn verify_save_ram<R, C>(
    reference: &mut R,
    candidate: &mut C,
    inputs: impl IntoIterator<Item = R::Input>,
    classifier: Option<&SaveClassifier>,
) -> Result<SaveRamVerified, SaveVerifyError<R::Error, C::Error>>
where
    R: SaveRam,
    C: SaveRam<Input = R::Input>,
{
    let classify = classifier
        .map(|cls| move |bytes: Option<&[u8]>| cls.classify(bytes).map_err(|e| e.to_string()));
    let verified =
        kit_verify::verify_save_ram(reference, candidate, inputs, Some(SAVE_RAM_LEN), classify)
            .map_err(|err| match err {
                RunError::Reference(pos, e) => RunError::Reference(pos, e),
                RunError::Candidate(pos, e) => RunError::Candidate(pos, e),
                RunError::Observation(pos, obs) => {
                    let mapped = match obs {
                        kit_verify::SaveObserveError::ReferenceSaveRam(e) => {
                            SaveObserveError::ReferenceSaveRam(e)
                        }
                        kit_verify::SaveObserveError::CandidateSaveRam(e) => {
                            SaveObserveError::CandidateSaveRam(e)
                        }
                        kit_verify::SaveObserveError::Mismatch(m) => {
                            SaveObserveError::Mismatch(map_mismatch(m))
                        }
                        kit_verify::SaveObserveError::Classify(msg) => {
                            unreachable!("compare_save_ram verified SAVE_RAM_LEN: {msg}")
                        }
                    };
                    RunError::Observation(pos, mapped)
                }
                _ => unreachable!("unexpected RunError variant"),
            })?;
    Ok(SaveRamVerified {
        position: verified.position,
        final_sha256: verified.final_sha256,
        final_classification: verified.final_classification,
    })
}
