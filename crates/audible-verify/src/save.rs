//! Byte-for-byte 8 KiB battery-backed `SaveRam` (`$6000..=$7FFF`) lockstep
//! verification on top of [`kit_oracle::backend::SaveRam`].

use std::fmt;
use std::num::NonZeroU32;

use audible_core::{SAVE_RAM_LEN, SaveClassifier, StartupCondition};
use kit_oracle::backend::SaveRam;
use kit_oracle::lockstep::{self, Position, RunError};
use kit_oracle::sha256;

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
    Byte {
        /// Zero-based offset (`0..8192`, corresponding to `$6000 + offset`).
        offset: usize,
        /// Reference byte.
        expected: u8,
        /// Candidate byte.
        actual: u8,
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
            Self::Byte {
                offset,
                expected,
                actual,
            } => write!(
                f,
                "save RAM mismatch at offset {offset:#06x} (${:04x}): expected {expected:#04x}, actual {actual:#04x}",
                0x6000 + offset
            ),
            Self::Classification { expected, actual } => write!(
                f,
                "save classification mismatch: expected {expected:?}, actual {actual:?}"
            ),
        }
    }
}

/// Compares two optional 8 KiB battery-backed save RAM snapshots byte-for-byte.
///
/// Fails closed if either present image has length other than [`SAVE_RAM_LEN`].
#[must_use]
pub fn compare_save_ram(expected: Option<&[u8]>, actual: Option<&[u8]>) -> Option<SaveRamMismatch> {
    match (expected, actual) {
        (None, None) => None,
        (Some(_), None) => Some(SaveRamMismatch::Presence {
            expected_present: true,
            actual_present: false,
        }),
        (None, Some(_)) => Some(SaveRamMismatch::Presence {
            expected_present: false,
            actual_present: true,
        }),
        (Some(exp), Some(act)) => {
            if exp.len() != SAVE_RAM_LEN || act.len() != SAVE_RAM_LEN {
                return Some(SaveRamMismatch::Length {
                    expected: exp.len(),
                    actual: act.len(),
                });
            }
            if let Some(offset) = exp.iter().zip(act).position(|(a, b)| a != b) {
                return Some(SaveRamMismatch::Byte {
                    offset,
                    expected: exp[offset],
                    actual: act[offset],
                });
            }
            None
        }
    }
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
    let mut final_sha256 = None;
    let mut final_classification = None;
    let position = lockstep::run_with_setup(
        lockstep::by_boundary(reference),
        lockstep::by_boundary(candidate),
        inputs,
        NonZeroU32::MIN,
        |_, _, _, _| Ok(()),
        |_, reference, candidate| {
            let exp = reference
                .save_ram()
                .map_err(SaveObserveError::ReferenceSaveRam)?;
            let act = candidate
                .save_ram()
                .map_err(SaveObserveError::CandidateSaveRam)?;
            if let Some(mismatch) = compare_save_ram(exp.as_deref(), act.as_deref()) {
                return Err(SaveObserveError::Mismatch(mismatch));
            }
            if let Some(cls) = classifier {
                let exp_c = cls
                    .classify(exp.as_deref())
                    .expect("compare_save_ram verified SAVE_RAM_LEN");
                let act_c = cls
                    .classify(act.as_deref())
                    .expect("compare_save_ram verified SAVE_RAM_LEN");
                if exp_c != act_c {
                    return Err(SaveObserveError::Mismatch(
                        SaveRamMismatch::Classification {
                            expected: exp_c,
                            actual: act_c,
                        },
                    ));
                }
                final_classification = Some(act_c);
            }
            final_sha256 = act.as_deref().map(sha256);
            Ok(())
        },
    )?;

    Ok(SaveRamVerified {
        position,
        final_sha256,
        final_classification,
    })
}
