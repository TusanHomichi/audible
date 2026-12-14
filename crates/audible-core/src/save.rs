//! Save-RAM integrity classification for power-on [`StartupCondition`].
//!
//! Classifies an optional 8,192-byte NES battery-backed save-RAM image into the
//! existing [`StartupCondition`] enum using caller-supplied private parameters
//! (a 7-byte expected header and a wrapping 16-bit additive checksum bias):
//!
//! 1. `None` maps to [`StartupCondition::InitialOrBadHeader`].
//! 2. `Some(bytes)` with `bytes.len() != SAVE_RAM_LEN` returns
//!    [`SaveError::InvalidLength`].
//! 3. A header mismatch in [`SAVE_HEADER_RANGE`] (`1719..1726`) maps to
//!    [`StartupCondition::InitialOrBadHeader`] before the checksum is evaluated.
//! 4. Otherwise, the wrapping `u16` sum of the unsigned bytes across
//!    [`SAVE_PROTECTED_SPANS`] (`1728..3838` and `4098..8050`) plus the
//!    caller's additive bias is compared against the little-endian `u16` stored
//!    at [`SAVE_CHECKSUM_RANGE`] (`1726..1728`): equal maps to
//!    [`StartupCondition::ValidExisting`], unequal maps to
//!    [`StartupCondition::CorruptedPayload`].
//!
//! Bytes outside the header, checksum, and protected spans (`0..1719`,
//! `3838..4098`, `8050..8192`) do not affect classification.

use std::fmt;
use std::ops::Range;

use crate::start::StartupCondition;

/// Required byte length of an NES battery-backed save-RAM image (`0x2000`).
pub const SAVE_RAM_LEN: usize = 8192;

/// Byte length of the save header checked before the payload checksum.
pub const SAVE_HEADER_LEN: usize = 7;

/// Byte range of the 7-byte save header (`0x06B7..0x06BE`).
pub const SAVE_HEADER_RANGE: Range<usize> = 1719..1726;

/// Byte range of the stored little-endian `u16` checksum (`0x06BE..0x06C0`).
pub const SAVE_CHECKSUM_RANGE: Range<usize> = 1726..1728;

/// Protected payload spans summed as unsigned bytes (`0x06C0..0x0EFE` and `0x1002..0x1F72`).
pub const SAVE_PROTECTED_SPANS: [Range<usize>; 2] = [1728..3838, 4098..8050];

/// Error returned when classifying or inspecting an optional save-RAM image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SaveError {
    /// Supplied save-RAM byte slice did not have length [`SAVE_RAM_LEN`] (`8,192`).
    InvalidLength {
        /// Byte length supplied by the caller.
        actual: usize,
        /// Required save-RAM byte length ([`SAVE_RAM_LEN`]).
        expected: usize,
    },
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::InvalidLength { actual, expected } => {
                write!(
                    f,
                    "invalid save-RAM length: got {actual} bytes, expected {expected}"
                )
            }
        }
    }
}

impl std::error::Error for SaveError {}

/// Classifier mapping an optional 8,192-byte save-RAM image to [`StartupCondition`].
///
/// The expected 7-byte header and wrapping `u16` additive checksum bias are
/// private caller-supplied parameters and are never exposed through accessors,
/// [`fmt::Debug`], or serialization.
#[derive(Clone, Copy)]
pub struct SaveClassifier {
    expected_header: [u8; SAVE_HEADER_LEN],
    checksum_bias: u16,
}

impl fmt::Debug for SaveClassifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaveClassifier").finish_non_exhaustive()
    }
}

impl SaveClassifier {
    /// Creates a classifier from a caller-supplied 7-byte header and wrapping
    /// `u16` additive checksum bias.
    #[must_use]
    pub const fn new(expected_header: [u8; SAVE_HEADER_LEN], checksum_bias: u16) -> Self {
        Self {
            expected_header,
            checksum_bias,
        }
    }

    /// Derives an opaque classifier at runtime from a known-valid 8,192-byte
    /// save-RAM image without exposing its header bytes or checksum bias.
    ///
    /// The caller must establish validity independently. Deriving the bias from
    /// the very image being checked would make any correctly sized input pass.
    /// Use the resulting classifier to check other saves for the same version.
    ///
    /// # Errors
    ///
    /// Returns [`SaveError::InvalidLength`] if `save.len() != SAVE_RAM_LEN`.
    pub fn from_valid_save(save: &[u8]) -> Result<Self, SaveError> {
        let sram = validate_len(save)?;
        let expected_header: [u8; SAVE_HEADER_LEN] = sram[SAVE_HEADER_RANGE]
            .try_into()
            .expect("SAVE_HEADER_RANGE matches SAVE_HEADER_LEN");
        let checksum_bias = stored_checksum(sram).wrapping_sub(payload_sum(sram));
        Ok(Self {
            expected_header,
            checksum_bias,
        })
    }

    /// Classifies an optional 8,192-byte NES save-RAM image into [`StartupCondition`].
    ///
    /// `None` returns `Ok(StartupCondition::InitialOrBadHeader)`.
    ///
    /// # Errors
    ///
    /// Returns [`SaveError::InvalidLength`] if `save` is `Some(bytes)` with
    /// `bytes.len() != SAVE_RAM_LEN`.
    pub fn classify(&self, save: Option<&[u8]>) -> Result<StartupCondition, SaveError> {
        let Some(bytes) = save else {
            return Ok(StartupCondition::InitialOrBadHeader);
        };
        let sram = validate_len(bytes)?;
        if sram[SAVE_HEADER_RANGE] != self.expected_header {
            return Ok(StartupCondition::InitialOrBadHeader);
        }
        let expected = self.checksum_bias.wrapping_add(payload_sum(sram));
        if expected == stored_checksum(sram) {
            Ok(StartupCondition::ValidExisting)
        } else {
            Ok(StartupCondition::CorruptedPayload)
        }
    }
}

fn validate_len(bytes: &[u8]) -> Result<&[u8; SAVE_RAM_LEN], SaveError> {
    bytes.try_into().map_err(|_| SaveError::InvalidLength {
        actual: bytes.len(),
        expected: SAVE_RAM_LEN,
    })
}

const fn stored_checksum(sram: &[u8; SAVE_RAM_LEN]) -> u16 {
    u16::from_le_bytes([
        sram[SAVE_CHECKSUM_RANGE.start],
        sram[SAVE_CHECKSUM_RANGE.start + 1],
    ])
}

fn payload_sum(sram: &[u8; SAVE_RAM_LEN]) -> u16 {
    let mut sum = 0u16;
    for span in SAVE_PROTECTED_SPANS {
        for &byte in &sram[span] {
            sum = sum.wrapping_add(u16::from(byte));
        }
    }
    sum
}
