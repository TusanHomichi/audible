//! Lockstep `$4000..=$4017` RP2A03 APU register write verification on top of
//! [`kit_oracle::backend::EventTrace`].
//!
//! Comparing ordered per-frame [`ApuWrite`] logs rather than resampled PCM
//! isolates 6502 audio driver parity (and extracted `.nsf` bankswitch parity)
//! from analog filter curves, DC blockers, and sample-rate resampling phase.

use std::fmt;
use std::num::NonZeroU32;

use audible_core::ApuWrite;
use kit_oracle::backend::EventTrace;
use kit_oracle::lockstep::{self, Position, RunError};
use kit_oracle::sha256;

/// Event filter passed to [`EventTrace::start_trace`] for RP2A03 verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApuTraceFilter {
    /// Observe every writable RP2A03 register (`$4000..=$4013`, `$4015`, `$4017`).
    #[default]
    AllRegisters,
    /// Observe `$4000..=$4013` and `$4015`, omitting `$4017` frame-counter writes
    /// (useful when comparing an `.nsf` driver against a full ROM whose NMI
    /// writes `$4017` outside the sound engine).
    WithoutFrameCounter,
}

impl ApuTraceFilter {
    /// Returns `true` if `write` passes this filter.
    #[must_use]
    pub const fn accepts(self, write: ApuWrite) -> bool {
        if !ApuWrite::is_apu_register(write.addr) {
            return false;
        }
        match self {
            Self::AllRegisters => true,
            Self::WithoutFrameCounter => write.addr != 0x4017,
        }
    }
}

/// Options governing per-frame [`ApuWrite`] comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ApuTraceOptions {
    /// Filter applied symmetrically to both reference and candidate writes
    /// before comparison.
    pub filter: ApuTraceFilter,
    /// When `true`, compare only the final value written to each distinct APU
    /// register within a frame (in ascending address order) instead of the
    /// exact chronological write sequence. Defaults to `false` (strict order).
    pub final_register_state_only: bool,
}

/// First RP2A03 register-stream difference at a single host boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApuTraceMismatch {
    /// One side emitted an invalid non-APU bus address (e.g. `$4014` OAM DMA or
    /// `$4016` controller strobe).
    InvalidAddress {
        /// `true` if the reference emitted the invalid address; `false` for candidate.
        from_reference: bool,
        /// The offending write.
        write: ApuWrite,
    },
    /// The two sides emitted different numbers of matching writes on this frame
    /// (after matching prefixes).
    WriteCount {
        /// Reference write count on this frame.
        expected: usize,
        /// Candidate write count on this frame.
        actual: usize,
        /// First extra or missing write at `expected.min(actual)`.
        first_extra_or_missing: ApuWrite,
    },
    /// Write `index` on this frame differed in register address or value.
    WriteAt {
        /// Zero-based index within the frame's filtered write list.
        index: usize,
        /// Reference write.
        expected: ApuWrite,
        /// Candidate write.
        actual: ApuWrite,
    },
}

impl fmt::Display for ApuTraceMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::InvalidAddress {
                from_reference,
                write,
            } => write!(
                f,
                "{} emitted non-APU register write ${:04X} = ${:02X}",
                if from_reference {
                    "reference"
                } else {
                    "candidate"
                },
                write.addr,
                write.value
            ),
            Self::WriteCount {
                expected,
                actual,
                first_extra_or_missing,
            } => write!(
                f,
                "APU write count mismatch: expected {expected}, actual {actual} (first extra/missing: ${:04X} = ${:02X})",
                first_extra_or_missing.addr, first_extra_or_missing.value
            ),
            Self::WriteAt {
                index,
                expected,
                actual,
            } => write!(
                f,
                "APU write[{index}] mismatch: expected ${:04X}=${:02X}, actual ${:04X}=${:02X}",
                expected.addr, expected.value, actual.addr, actual.value
            ),
        }
    }
}

/// Compares one frame's reference (`expected`) and candidate (`actual`) RP2A03
/// register writes under `opts`.
///
/// Fails closed if either slice contains a non-APU address (such as `$4014` or
/// `$4016`).
#[must_use]
pub fn compare_frame_writes(
    expected: &[ApuWrite],
    actual: &[ApuWrite],
    opts: ApuTraceOptions,
) -> Option<ApuTraceMismatch> {
    if let Some(&bad) = expected.iter().find(|w| !ApuWrite::is_apu_register(w.addr)) {
        return Some(ApuTraceMismatch::InvalidAddress {
            from_reference: true,
            write: bad,
        });
    }
    if let Some(&bad) = actual.iter().find(|w| !ApuWrite::is_apu_register(w.addr)) {
        return Some(ApuTraceMismatch::InvalidAddress {
            from_reference: false,
            write: bad,
        });
    }

    let exp = normalize_writes(expected, opts);
    let act = normalize_writes(actual, opts);

    for (index, (&e, &a)) in exp.iter().zip(&act).enumerate() {
        if e != a {
            return Some(ApuTraceMismatch::WriteAt {
                index,
                expected: e,
                actual: a,
            });
        }
    }
    if exp.len() != act.len() {
        let common = exp.len().min(act.len());
        let first_extra_or_missing = if exp.len() > act.len() {
            exp[common]
        } else {
            act[common]
        };
        return Some(ApuTraceMismatch::WriteCount {
            expected: exp.len(),
            actual: act.len(),
            first_extra_or_missing,
        });
    }
    None
}

pub(crate) fn normalize_writes(writes: &[ApuWrite], opts: ApuTraceOptions) -> Vec<ApuWrite> {
    let filtered = writes.iter().copied().filter(|&w| opts.filter.accepts(w));
    if !opts.final_register_state_only {
        return filtered.collect();
    }
    let mut slots: [Option<u8>; 24] = [None; 24];
    for w in filtered {
        slots[usize::from(w.addr - 0x4000)] = Some(w.value);
    }
    let mut out = Vec::new();
    for (off, val) in slots.into_iter().enumerate() {
        if let Some(value) = val {
            out.push(ApuWrite {
                addr: 0x4000 + off as u16,
                value,
            });
        }
    }
    out
}

/// Failure during RP2A03 register trace verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApuObserveError<RE, CE> {
    /// Starting or draining the reference [`EventTrace`] failed.
    ReferenceTrace(RE),
    /// Starting or draining the candidate [`EventTrace`] failed.
    CandidateTrace(CE),
    /// First register-stream mismatch on this host frame.
    Mismatch(ApuTraceMismatch),
}

impl<RE: fmt::Display, CE: fmt::Display> fmt::Display for ApuObserveError<RE, CE> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReferenceTrace(err) => write!(f, "reference APU trace failed: {err}"),
            Self::CandidateTrace(err) => write!(f, "candidate APU trace failed: {err}"),
            Self::Mismatch(mismatch) => mismatch.fmt(f),
        }
    }
}

impl<RE: std::error::Error, CE: std::error::Error> std::error::Error for ApuObserveError<RE, CE> {}

/// Error returned by [`verify_apu_trace`].
pub type ApuVerifyError<RE, CE> = RunError<RE, CE, ApuObserveError<RE, CE>>;

/// Summary returned when every frame's RP2A03 register writes match identically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApuTraceVerified {
    /// Final verified lockstep position.
    pub position: Position,
    /// Total filtered [`ApuWrite`] events verified across all frames.
    pub total_writes: u64,
    /// Lowercase SHA-256 digest over the canonical verified register stream
    /// (`[frame_le_u64, count_le_u32, (addr_le_u16, value_u8)*]*`).
    pub trace_sha256: String,
}

/// Verifies per-frame RP2A03 `$4000..=$4017` register writes in lockstep
/// between `reference` and `candidate` using [`EventTrace`].
///
/// Calls [`EventTrace::start_trace`] on both backends before stepping, then
/// drains and compares every frame's writes via [`compare_frame_writes`].
///
/// # Errors
///
/// Stops immediately on the first register mismatch, invalid bus address, or
/// backend error and returns [`ApuVerifyError`].
pub fn verify_apu_trace<R, C>(
    reference: &mut R,
    candidate: &mut C,
    inputs: impl IntoIterator<Item = R::Input>,
    opts: ApuTraceOptions,
) -> Result<ApuTraceVerified, ApuVerifyError<R::Error, C::Error>>
where
    R: EventTrace<Filter = ApuTraceFilter, Event = ApuWrite>,
    C: EventTrace<Input = R::Input, Filter = ApuTraceFilter, Event = ApuWrite>,
{
    let mut started = false;
    let mut ref_events = Vec::new();
    let mut cand_events = Vec::new();
    let mut total_writes = 0u64;
    let mut canonical_bytes = Vec::new();

    let position = lockstep::run_with_setup(
        lockstep::by_boundary(reference),
        lockstep::by_boundary(candidate),
        inputs,
        NonZeroU32::MIN,
        |_, _, reference, candidate| {
            if !started {
                reference
                    .start_trace(&opts.filter)
                    .map_err(ApuObserveError::ReferenceTrace)?;
                candidate
                    .start_trace(&opts.filter)
                    .map_err(ApuObserveError::CandidateTrace)?;
                started = true;
            }
            Ok(())
        },
        |pos, reference, candidate| {
            ref_events.clear();
            cand_events.clear();
            reference
                .drain_trace(&mut ref_events)
                .map_err(ApuObserveError::ReferenceTrace)?;
            candidate
                .drain_trace(&mut cand_events)
                .map_err(ApuObserveError::CandidateTrace)?;

            if let Some(mismatch) = compare_frame_writes(&ref_events, &cand_events, opts) {
                return Err(ApuObserveError::Mismatch(mismatch));
            }

            let normalized = normalize_writes(&cand_events, opts);
            total_writes = total_writes.saturating_add(normalized.len() as u64);
            canonical_bytes.extend_from_slice(&pos.input.to_le_bytes());
            canonical_bytes.extend_from_slice(&(normalized.len() as u32).to_le_bytes());
            for w in normalized {
                canonical_bytes.extend_from_slice(&w.addr.to_le_bytes());
                canonical_bytes.push(w.value);
            }
            Ok(())
        },
    )?;

    Ok(ApuTraceVerified {
        position,
        total_writes,
        trace_sha256: sha256(&canonical_bytes),
    })
}
