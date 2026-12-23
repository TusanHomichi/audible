//! Combined single-pass multi-channel lockstep verifier for full post-menu
//! screen flows (`VideoInspect` PPU hardware state + 6-bit `IndexedVideo` +
//! `Video` `FrameReceipt`).
//!
//! Avoids re-running an oracle emulator separately for PPU structure and pixel
//! parity: one lockstep pass over an input tape checks structural PPU state,
//! 6-bit 2C02 palette-index pixels, and final RGB24 `FrameReceipt` hashes
//! together, stopping on the very first divergence on any channel.

use std::fmt;
use std::num::NonZeroU32;

use audible_core::NES_PIXEL_COUNT;
use kit_oracle::backend::{Video, VideoInspect};
use kit_oracle::lockstep::{self, Position, RunError};
use kit_oracle::{FrameReceipt, Mismatch as PixelMismatch, Region};

use crate::ppu::{
    IndexedFrame, IndexedFrameError, IndexedPixelMismatch, IndexedVideo, PpuDiffOptions,
    PpuMismatch, PpuSnapshot,
};

/// Configuration for [`verify_session_visuals`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionVisualOptions {
    /// Options for structural [`PpuSnapshot`] diffing.
    pub ppu: PpuDiffOptions,
    /// Region checked for 6-bit indexed and RGB24 pixel equality.
    pub region: Region,
    /// Also assert exact `Rgb24` equality via [`Video`] at every frame (enable
    /// when reference and candidate share the same 64-entry master palette).
    pub check_rgb24: bool,
}

impl Default for SessionVisualOptions {
    fn default() -> Self {
        Self {
            ppu: PpuDiffOptions::default(),
            region: IndexedFrame::full_region(),
            check_rgb24: false,
        }
    }
}

/// First multi-channel visual mismatch discovered during a combined lockstep pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CombinedObserveError<RE, CE> {
    /// Reference [`VideoInspect`] read failed.
    ReferencePpu(RE),
    /// Candidate [`VideoInspect`] read failed.
    CandidatePpu(CE),
    /// Structural [`PpuSnapshot`] mismatch (checked before pixels for sharper
    /// root-cause diagnostics).
    PpuMismatch(PpuMismatch),
    /// Reference [`IndexedVideo`] read failed.
    ReferenceIndexed(RE),
    /// Candidate [`IndexedVideo`] read failed.
    CandidateIndexed(CE),
    /// Invalid 6-bit 2C02 index returned by reference.
    InvalidReferenceIndexed(IndexedFrameError),
    /// Invalid 6-bit 2C02 index returned by candidate.
    InvalidCandidateIndexed(IndexedFrameError),
    /// Region or RGB24 frame comparison error.
    FrameError(kit_oracle::Error),
    /// 6-bit indexed pixel mismatch (can occur even when PPU snapshots match if
    /// CHR banks or PPU rasterizers diverge).
    IndexedMismatch {
        /// First differing 6-bit pixel.
        first: IndexedPixelMismatch,
        /// Total differing pixels in `region`.
        mismatch_count: usize,
        /// Reference indexed frame SHA-256.
        expected_sha256: String,
        /// Candidate indexed frame SHA-256.
        actual_sha256: String,
    },
    /// Reference [`Video`] read failed.
    ReferenceRgb(RE),
    /// Candidate [`Video`] read failed.
    CandidateRgb(CE),
    /// RGB24 pixel mismatch (when `check_rgb24` is enabled).
    RgbMismatch(PixelMismatch),
}

impl<RE: fmt::Display, CE: fmt::Display> fmt::Display for CombinedObserveError<RE, CE> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReferencePpu(err) => write!(f, "reference video_state failed: {err}"),
            Self::CandidatePpu(err) => write!(f, "candidate video_state failed: {err}"),
            Self::PpuMismatch(m) => m.fmt(f),
            Self::ReferenceIndexed(err) => write!(f, "reference indexed_video failed: {err}"),
            Self::CandidateIndexed(err) => write!(f, "candidate indexed_video failed: {err}"),
            Self::InvalidReferenceIndexed(err) => {
                write!(f, "invalid reference indexed frame: {err}")
            }
            Self::InvalidCandidateIndexed(err) => {
                write!(f, "invalid candidate indexed frame: {err}")
            }
            Self::FrameError(err) => write!(f, "frame check error: {err}"),
            Self::IndexedMismatch {
                first,
                mismatch_count,
                expected_sha256,
                actual_sha256,
            } => write!(
                f,
                "{first} ({mismatch_count} differing pixels; expected sha256={expected_sha256}, actual sha256={actual_sha256})"
            ),
            Self::ReferenceRgb(err) => write!(f, "reference video failed: {err}"),
            Self::CandidateRgb(err) => write!(f, "candidate video failed: {err}"),
            Self::RgbMismatch(m) => m.fmt(f),
        }
    }
}

impl<RE: std::error::Error, CE: std::error::Error> std::error::Error
    for CombinedObserveError<RE, CE>
{
}

/// Error returned by [`verify_session_visuals`].
pub type CombinedVerifyError<RE, CE> = RunError<RE, CE, CombinedObserveError<RE, CE>>;

/// Summary returned when every frame passes structural PPU, 6-bit indexed, and
/// optional RGB24 checks in one combined lockstep run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionVisualVerified {
    /// Final verified lockstep position.
    pub position: Position,
    /// Lowercase SHA-256 of the final verified 6-bit indexed frame.
    pub final_indexed_sha256: String,
    /// Final RGB24 [`FrameReceipt`] when `check_rgb24` was enabled.
    pub final_rgb_receipt: Option<FrameReceipt>,
}

/// Single-pass combined lockstep verification over structural [`PpuSnapshot`],
/// 6-bit [`IndexedFrame`], and optional `Rgb24` frames.
///
/// Checks PPU state first (for exact tile/attr/palette/OAM/band diagnostics),
/// then checks 6-bit indexed pixels (catching CHR bank or rasterizer bugs), and
/// optionally checks RGB24 pixels + [`FrameReceipt`].
///
/// # Errors
///
/// Stops immediately on the first mismatch on any channel.
pub fn verify_session_visuals<R, C>(
    reference: &mut R,
    candidate: &mut C,
    inputs: impl IntoIterator<Item = R::Input>,
    opts: SessionVisualOptions,
) -> Result<SessionVisualVerified, CombinedVerifyError<R::Error, C::Error>>
where
    R: VideoInspect<State = PpuSnapshot> + IndexedVideo + Video,
    C: VideoInspect<Input = R::Input, State = PpuSnapshot> + IndexedVideo + Video,
{
    let mut ref_idx = Box::new([0u8; NES_PIXEL_COUNT]);
    let mut cand_idx = Box::new([0u8; NES_PIXEL_COUNT]);
    let mut final_indexed_sha256 = String::new();
    let mut final_rgb_receipt = None;

    let position = lockstep::run_with_setup(
        lockstep::by_boundary(reference),
        lockstep::by_boundary(candidate),
        inputs,
        NonZeroU32::MIN,
        |_, _, _, _| Ok(()),
        |pos, reference, candidate| {
            // 1. Structural PPU hardware state
            let exp_ppu = reference
                .video_state()
                .map_err(CombinedObserveError::ReferencePpu)?;
            let act_ppu = candidate
                .video_state()
                .map_err(CombinedObserveError::CandidatePpu)?;
            if let Some(mismatch) = exp_ppu.first_mismatch(&act_ppu, opts.ppu) {
                return Err(CombinedObserveError::PpuMismatch(mismatch));
            }

            // 2. 6-bit 2C02 palette-indexed pixels (catches CHR / rasterizer divergence)
            reference
                .indexed_video(&mut ref_idx)
                .map_err(CombinedObserveError::ReferenceIndexed)?;
            candidate
                .indexed_video(&mut cand_idx)
                .map_err(CombinedObserveError::CandidateIndexed)?;
            let expected = IndexedFrame::from_slice(ref_idx.as_slice())
                .map_err(CombinedObserveError::InvalidReferenceIndexed)?;
            let actual = IndexedFrame::from_slice(cand_idx.as_slice())
                .map_err(CombinedObserveError::InvalidCandidateIndexed)?;
            if let Some(first) = expected
                .first_mismatch(&actual, opts.region)
                .map_err(CombinedObserveError::FrameError)?
            {
                let mismatch_count = expected
                    .mismatch_count(&actual, opts.region)
                    .map_err(CombinedObserveError::FrameError)?;
                return Err(CombinedObserveError::IndexedMismatch {
                    first,
                    mismatch_count,
                    expected_sha256: expected.sha256(),
                    actual_sha256: actual.sha256(),
                });
            }
            final_indexed_sha256 = actual.sha256();

            // 3. Optional exact RGB24 frame check + FrameReceipt
            if opts.check_rgb24 {
                let exp_rgb = reference
                    .video()
                    .map_err(CombinedObserveError::ReferenceRgb)?;
                let act_rgb = candidate
                    .video()
                    .map_err(CombinedObserveError::CandidateRgb)?;
                if let Some(mismatch) = exp_rgb
                    .first_mismatch(act_rgb, opts.region)
                    .map_err(CombinedObserveError::FrameError)?
                {
                    return Err(CombinedObserveError::RgbMismatch(mismatch));
                }
                final_rgb_receipt = Some(
                    FrameReceipt::capture(pos.input, act_rgb)
                        .map_err(CombinedObserveError::FrameError)?,
                );
            }
            Ok(())
        },
    )?;

    Ok(SessionVisualVerified {
        position,
        final_indexed_sha256,
        final_rgb_receipt,
    })
}
