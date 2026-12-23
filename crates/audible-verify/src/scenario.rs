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
use kit_oracle::backend::{EventTrace, PatchRam, VideoInspect, WorkRam};
use kit_oracle::lockstep::{self, Position, RunError};
use kit_oracle::{Region, sha256};

use crate::audio::{
    ApuTraceFilter, ApuTraceMismatch, ApuTraceOptions, compare_frame_writes, normalize_writes,
};
use crate::ppu::{
    IndexedFrame, IndexedFrameError, IndexedPixelMismatch, IndexedVideo, PpuDiffOptions,
    PpuMismatch, PpuSnapshot,
};

/// Contiguous work-RAM fixture patch applied once before input 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RamPatch {
    /// Starting CPU work-RAM offset (e.g., `0x0030`).
    pub offset: usize,
    /// Exact bytes written starting at `offset`.
    pub bytes: Vec<u8>,
}

/// Named contiguous work-RAM span verified on every host frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RamWatch {
    /// Human-readable field label (e.g., `"rng_seed"`, `"ball_x"`).
    pub label: &'static str,
    /// Starting CPU work-RAM offset.
    pub offset: usize,
    /// Number of bytes to compare.
    pub len: usize,
}

/// First mismatch observed inside a [`RamWatch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RamWatchMismatch {
    /// Watch label.
    pub label: &'static str,
    /// Absolute work-RAM byte offset (`watch.offset + byte_index`).
    pub offset: usize,
    /// Reference byte.
    pub expected: u8,
    /// Candidate byte.
    pub actual: u8,
}

impl fmt::Display for RamWatchMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "watch `{}` mismatch at ${:04x}: expected {:#04x}, actual {:#04x}",
            self.label, self.offset, self.expected, self.actual
        )
    }
}

/// Failure during [`verify_patched_scenario`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScenarioObserveError<RE, CE> {
    /// Patching reference work RAM failed.
    ReferencePatch(RE),
    /// Patching candidate work RAM failed.
    CandidatePatch(CE),
    /// Reading reference work RAM failed.
    ReferenceRam(RE),
    /// Reading candidate work RAM failed.
    CandidateRam(CE),
    /// A watch extended beyond the returned work-RAM buffer.
    WatchOutOfBounds {
        /// Offending watch label.
        label: &'static str,
        /// Required minimum work-RAM length.
        required: usize,
        /// Actual buffer length (`true` = reference, `false` = candidate).
        from_reference: bool,
        /// Returned length.
        actual: usize,
    },
    /// First differing byte across the configured watches.
    Mismatch(RamWatchMismatch),
}

impl<RE: fmt::Display, CE: fmt::Display> fmt::Display for ScenarioObserveError<RE, CE> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReferencePatch(err) => write!(f, "reference patch_ram failed: {err}"),
            Self::CandidatePatch(err) => write!(f, "candidate patch_ram failed: {err}"),
            Self::ReferenceRam(err) => write!(f, "reference work_ram failed: {err}"),
            Self::CandidateRam(err) => write!(f, "candidate work_ram failed: {err}"),
            Self::WatchOutOfBounds {
                label,
                required,
                from_reference,
                actual,
            } => write!(
                f,
                "watch `{label}` requires {required} work_ram bytes, {} returned {actual}",
                if *from_reference {
                    "reference"
                } else {
                    "candidate"
                }
            ),
            Self::Mismatch(m) => m.fmt(f),
        }
    }
}

impl<RE: std::error::Error, CE: std::error::Error> std::error::Error
    for ScenarioObserveError<RE, CE>
{
}

/// Error returned by [`verify_patched_scenario`].
pub type ScenarioVerifyError<RE, CE> = RunError<RE, CE, ScenarioObserveError<RE, CE>>;

/// Summary returned when a patched micro-scenario passes every watch on every
/// frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioVerified {
    /// Final verified lockstep position.
    pub position: Position,
    /// Lowercase SHA-256 of the concatenated final watch slices.
    pub final_watch_sha256: String,
}

/// Applies `initial_patches` to both `reference` and `candidate` once before
/// input 1, then runs both in lockstep and asserts every [`RamWatch`] matches
/// byte-for-byte on every frame.
///
/// # Errors
///
/// Stops immediately on the first patch error, out-of-bounds watch, or RAM
/// mismatch.
pub fn verify_patched_scenario<R, C>(
    reference: &mut R,
    candidate: &mut C,
    initial_patches: &[RamPatch],
    watches: &[RamWatch],
    inputs: impl IntoIterator<Item = R::Input>,
) -> Result<ScenarioVerified, ScenarioVerifyError<R::Error, C::Error>>
where
    R: PatchRam,
    C: PatchRam<Input = R::Input>,
{
    let mut patched = false;
    let mut ref_ram = Vec::new();
    let mut cand_ram = Vec::new();
    let mut final_watch_bytes = Vec::new();

    let position = lockstep::run_with_setup(
        lockstep::by_boundary(reference),
        lockstep::by_boundary(candidate),
        inputs,
        NonZeroU32::MIN,
        |_, _, reference, candidate| {
            if !patched {
                for patch in initial_patches {
                    reference
                        .patch_ram(patch.offset, &patch.bytes)
                        .map_err(ScenarioObserveError::ReferencePatch)?;
                    candidate
                        .patch_ram(patch.offset, &patch.bytes)
                        .map_err(ScenarioObserveError::CandidatePatch)?;
                }
                patched = true;
            }
            Ok(())
        },
        |_, reference, candidate| {
            ref_ram.clear();
            cand_ram.clear();
            reference
                .work_ram(&mut ref_ram)
                .map_err(ScenarioObserveError::ReferenceRam)?;
            candidate
                .work_ram(&mut cand_ram)
                .map_err(ScenarioObserveError::CandidateRam)?;

            final_watch_bytes.clear();
            for watch in watches {
                let Some(end) = watch.offset.checked_add(watch.len) else {
                    return Err(ScenarioObserveError::WatchOutOfBounds {
                        label: watch.label,
                        required: usize::MAX,
                        from_reference: true,
                        actual: ref_ram.len(),
                    });
                };
                if end > ref_ram.len() {
                    return Err(ScenarioObserveError::WatchOutOfBounds {
                        label: watch.label,
                        required: end,
                        from_reference: true,
                        actual: ref_ram.len(),
                    });
                }
                if end > cand_ram.len() {
                    return Err(ScenarioObserveError::WatchOutOfBounds {
                        label: watch.label,
                        required: end,
                        from_reference: false,
                        actual: cand_ram.len(),
                    });
                }
                let exp = &ref_ram[watch.offset..end];
                let act = &cand_ram[watch.offset..end];
                if let Some(i) = exp.iter().zip(act).position(|(a, b)| a != b) {
                    return Err(ScenarioObserveError::Mismatch(RamWatchMismatch {
                        label: watch.label,
                        offset: watch.offset + i,
                        expected: exp[i],
                        actual: act[i],
                    }));
                }
                final_watch_bytes.extend_from_slice(act);
            }
            Ok(())
        },
    )?;

    Ok(ScenarioVerified {
        position,
        final_watch_sha256: sha256(&final_watch_bytes),
    })
}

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
