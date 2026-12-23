//! Deterministic [`PatchRam`]-seeded micro-scenarios and two-emulator
//! cross-checking on top of `kit-oracle`.
//!
//! - [`verify_patched_scenario`] injects identical initial memory fixtures
//!   (for example, RNG seed, down/distance, play call, and initial actor
//!   coordinates) into both reference and candidate before input 1, then
//!   verifies named work-RAM watch ranges on every frame.
//! - [`cross_check_oracles`] drives two independent cycle-accurate NES
//!   emulators (such as `jgenesis` and a secondary emulator) on the same input
//!   tape and proves they agree on Work RAM, structural PPU state, 6-bit
//!   indexed pixels, and RP2A03 register logs before promoting a trace to a
//!   parity target.

use std::fmt;
use std::num::NonZeroU32;

use audible_core::{ApuWrite, NES_PIXEL_COUNT};
use kit_oracle::backend::{EventTrace, VideoInspect, WorkRam};
use kit_oracle::lockstep::{self, Position, RunError};
pub use kit_oracle::verify::{
    RamPatch, RamWatch, RamWatchMismatch, ScenarioObserveError, ScenarioVerified,
    ScenarioVerifyError, verify_patched_scenario,
};
use kit_oracle::{Region, sha256};

use crate::audio::{
    ApuTraceFilter, ApuTraceMismatch, ApuTraceOptions, compare_frame_writes, normalize_writes,
};
use crate::ppu::{
    IndexedFrame, IndexedFrameError, IndexedPixelMismatch, IndexedVideo, PpuDiffOptions,
    PpuMismatch, PpuSnapshot,
};

/// Options for [`cross_check_oracles`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrossCheckOptions {
    /// Structural PPU comparison options.
    pub ppu: PpuDiffOptions,
    /// Pixel region checked for 6-bit indexed frame equality.
    pub region: Region,
    /// APU register trace comparison options.
    pub apu: ApuTraceOptions,
    /// Number of leading work-RAM bytes to compare (e.g., `0x0800` for full NES
    /// 2 KiB internal RAM).
    pub work_ram_len: usize,
}

impl Default for CrossCheckOptions {
    fn default() -> Self {
        Self {
            ppu: PpuDiffOptions::default(),
            region: IndexedFrame::full_region(),
            apu: ApuTraceOptions::default(),
            work_ram_len: 0x0800,
        }
    }
}

/// First disagreement discovered between two independent NES oracle emulators.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrossCheckError<AE, BE> {
    /// Primary oracle backend observation error.
    Primary(AE),
    /// Secondary oracle backend observation error.
    Secondary(BE),
    /// One oracle returned fewer work-RAM bytes than `work_ram_len`.
    WorkRamTooShort {
        /// `true` if primary, `false` if secondary.
        primary: bool,
        /// Actual returned length.
        actual: usize,
        /// Required length.
        required: usize,
    },
    /// First differing CPU work-RAM byte between the two emulators.
    WorkRamMismatch {
        /// Byte offset in `$0000..$0800`.
        offset: usize,
        /// Primary emulator byte.
        primary: u8,
        /// Secondary emulator byte.
        secondary: u8,
    },
    /// Structural PPU disagreement between the two emulators.
    PpuDisagreement(PpuMismatch),
    /// Invalid 6-bit indexed frame returned by an oracle.
    InvalidIndexed {
        /// `true` if primary, `false` if secondary.
        primary: bool,
        /// Validation error.
        error: IndexedFrameError,
    },
    /// Region check error.
    RegionError(kit_oracle::Error),
    /// First 6-bit indexed pixel disagreement between the two emulators.
    IndexedDisagreement(IndexedPixelMismatch),
    /// Per-frame RP2A03 register log disagreement between the two emulators.
    ApuDisagreement(ApuTraceMismatch),
}

impl<AE: fmt::Display, BE: fmt::Display> fmt::Display for CrossCheckError<AE, BE> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Primary(err) => write!(f, "primary oracle error: {err}"),
            Self::Secondary(err) => write!(f, "secondary oracle error: {err}"),
            Self::WorkRamTooShort {
                primary,
                actual,
                required,
            } => write!(
                f,
                "{} oracle work_ram too short: got {actual}, need {required}",
                if *primary { "primary" } else { "secondary" }
            ),
            Self::WorkRamMismatch {
                offset,
                primary,
                secondary,
            } => write!(
                f,
                "oracle work_ram disagreement at ${offset:04x}: primary {primary:#04x}, secondary {secondary:#04x}"
            ),
            Self::PpuDisagreement(m) => write!(f, "oracle PPU disagreement: {m}"),
            Self::InvalidIndexed { primary, error } => write!(
                f,
                "{} oracle returned invalid indexed frame: {error}",
                if *primary { "primary" } else { "secondary" }
            ),
            Self::RegionError(err) => write!(f, "cross-check region error: {err}"),
            Self::IndexedDisagreement(m) => write!(f, "oracle pixel disagreement: {m}"),
            Self::ApuDisagreement(m) => write!(f, "oracle APU disagreement: {m}"),
        }
    }
}

impl<AE: std::error::Error, BE: std::error::Error> std::error::Error for CrossCheckError<AE, BE> {}

/// Error returned by [`cross_check_oracles`].
pub type CrossCheckVerifyError<AE, BE> = RunError<AE, BE, CrossCheckError<AE, BE>>;

/// Result returned when two independent NES emulators agree across every frame
/// on Work RAM, PPU hardware state, 6-bit indexed pixels, and APU register logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OracleAgreement {
    /// Final verified lockstep position.
    pub position: Position,
    /// SHA-256 of the final agreed Work RAM slice.
    pub final_work_ram_sha256: String,
    /// SHA-256 of the final agreed 6-bit indexed frame.
    pub final_indexed_sha256: String,
    /// SHA-256 of the complete agreed per-frame RP2A03 register stream.
    pub apu_trace_sha256: String,
}

/// Cross-checks two independent cycle-accurate NES emulators (`primary`, e.g.
/// `jgenesis`, and `secondary`, e.g. Mesen2) across `inputs` on Work RAM,
/// structural [`PpuSnapshot`], 6-bit [`IndexedFrame`], and `$4000..=$4017`
/// [`ApuWrite`] register traces.
///
/// # Errors
///
/// Stops on the very first frame and channel where the two emulators disagree.
pub fn cross_check_oracles<A, B>(
    primary: &mut A,
    secondary: &mut B,
    inputs: impl IntoIterator<Item = A::Input>,
    opts: CrossCheckOptions,
) -> Result<OracleAgreement, CrossCheckVerifyError<A::Error, B::Error>>
where
    A: WorkRam
        + VideoInspect<State = PpuSnapshot>
        + IndexedVideo
        + EventTrace<Filter = ApuTraceFilter, Event = ApuWrite>,
    B: WorkRam<Input = A::Input>
        + VideoInspect<Input = A::Input, State = PpuSnapshot>
        + IndexedVideo<Input = A::Input>
        + EventTrace<Input = A::Input, Filter = ApuTraceFilter, Event = ApuWrite>,
{
    let mut started = false;
    let mut a_ram = Vec::new();
    let mut b_ram = Vec::new();
    let mut a_idx = Box::new([0u8; NES_PIXEL_COUNT]);
    let mut b_idx = Box::new([0u8; NES_PIXEL_COUNT]);
    let mut a_apu = Vec::new();
    let mut b_apu = Vec::new();
    let mut apu_stream = Vec::new();
    let mut final_work_ram_sha256 = String::new();
    let mut final_indexed_sha256 = String::new();

    let position = lockstep::run_with_setup(
        lockstep::by_boundary(primary),
        lockstep::by_boundary(secondary),
        inputs,
        NonZeroU32::MIN,
        |_, _, primary, secondary| {
            if !started {
                primary
                    .start_trace(&opts.apu.filter)
                    .map_err(CrossCheckError::Primary)?;
                secondary
                    .start_trace(&opts.apu.filter)
                    .map_err(CrossCheckError::Secondary)?;
                started = true;
            }
            Ok(())
        },
        |pos, primary, secondary| {
            // 1. Work RAM
            a_ram.clear();
            b_ram.clear();
            primary
                .work_ram(&mut a_ram)
                .map_err(CrossCheckError::Primary)?;
            secondary
                .work_ram(&mut b_ram)
                .map_err(CrossCheckError::Secondary)?;
            if a_ram.len() < opts.work_ram_len {
                return Err(CrossCheckError::WorkRamTooShort {
                    primary: true,
                    actual: a_ram.len(),
                    required: opts.work_ram_len,
                });
            }
            if b_ram.len() < opts.work_ram_len {
                return Err(CrossCheckError::WorkRamTooShort {
                    primary: false,
                    actual: b_ram.len(),
                    required: opts.work_ram_len,
                });
            }
            let a_slice = &a_ram[..opts.work_ram_len];
            let b_slice = &b_ram[..opts.work_ram_len];
            if let Some(offset) = a_slice.iter().zip(b_slice).position(|(x, y)| x != y) {
                return Err(CrossCheckError::WorkRamMismatch {
                    offset,
                    primary: a_slice[offset],
                    secondary: b_slice[offset],
                });
            }
            final_work_ram_sha256 = sha256(a_slice);

            // 2. Structural PPU state
            let a_ppu = primary.video_state().map_err(CrossCheckError::Primary)?;
            let b_ppu = secondary
                .video_state()
                .map_err(CrossCheckError::Secondary)?;
            if let Some(mismatch) = a_ppu.first_mismatch(&b_ppu, opts.ppu) {
                return Err(CrossCheckError::PpuDisagreement(mismatch));
            }

            // 3. 6-bit indexed pixels
            primary
                .indexed_video(&mut a_idx)
                .map_err(CrossCheckError::Primary)?;
            secondary
                .indexed_video(&mut b_idx)
                .map_err(CrossCheckError::Secondary)?;
            let a_frame = IndexedFrame::from_slice(a_idx.as_slice()).map_err(|error| {
                CrossCheckError::InvalidIndexed {
                    primary: true,
                    error,
                }
            })?;
            let b_frame = IndexedFrame::from_slice(b_idx.as_slice()).map_err(|error| {
                CrossCheckError::InvalidIndexed {
                    primary: false,
                    error,
                }
            })?;
            if let Some(mismatch) = a_frame
                .first_mismatch(&b_frame, opts.region)
                .map_err(CrossCheckError::RegionError)?
            {
                return Err(CrossCheckError::IndexedDisagreement(mismatch));
            }
            final_indexed_sha256 = a_frame.sha256();

            // 4. RP2A03 register trace
            a_apu.clear();
            b_apu.clear();
            primary
                .drain_trace(&mut a_apu)
                .map_err(CrossCheckError::Primary)?;
            secondary
                .drain_trace(&mut b_apu)
                .map_err(CrossCheckError::Secondary)?;
            if let Some(mismatch) = compare_frame_writes(&a_apu, &b_apu, opts.apu) {
                return Err(CrossCheckError::ApuDisagreement(mismatch));
            }
            let canonical_apu = normalize_writes(&a_apu, opts.apu);
            apu_stream.extend_from_slice(&pos.input.to_le_bytes());
            apu_stream.extend_from_slice(&(canonical_apu.len() as u32).to_le_bytes());
            for w in canonical_apu {
                apu_stream.extend_from_slice(&w.addr.to_le_bytes());
                apu_stream.push(w.value);
            }
            Ok(())
        },
    )?;

    Ok(OracleAgreement {
        position,
        final_work_ram_sha256,
        final_indexed_sha256,
        apu_trace_sha256: sha256(&apu_stream),
    })
}
