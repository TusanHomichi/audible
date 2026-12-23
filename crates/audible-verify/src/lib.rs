//! Lockstep `kit-oracle` verification library for [`audible_core::StartMachine`].
//!
//! Keeps all `kit-oracle` dependencies outside dependency-free `audible-core`.
//! Callers supply a reference [`WorkRam`] adapter with `Input = Pad`, a starting
//! [`StartupCondition`] (or any [`Candidate`], such as [`StartCandidate`]), and
//! a dense per-host-frame input stream.
//!
//! Verification drives both hosts one boundary at a time via
//! [`kit_oracle::lockstep::by_boundary`] and [`kit_oracle::lockstep::run`],
//! including single-frame pulses dropped during stalls, without feeding any
//! reference state back into the candidate.

use std::fmt;
use std::num::NonZeroU32;

pub mod audio;
pub mod ppu;
pub mod save;
pub mod scenario;
pub mod session;

use audible_core::{
    Pad, SaveClassifier, SaveError, StartError, StartMachine, StartStage, StartupCondition,
};
use kit_oracle::backend::{EmulatorBackend, Identity, WorkRam};
use kit_oracle::lockstep::{self, Position, RunError};

/// Work RAM offset of the 8-bit polled NMI clock (`$0030`).
pub const WORK_RAM_NMI_CLOCK: usize = 0x0030;

/// Work RAM offset of Player 1 held buttons in MSB-first serial bit order (`$0035`).
pub const WORK_RAM_HELD: usize = 0x0035;

/// Work RAM offset of Player 1 rising-edge pressed buttons (`$0038`).
pub const WORK_RAM_PRESSED: usize = 0x0038;

/// Work RAM offset of the active four-choice menu cursor index (`$00E1`).
pub const WORK_RAM_CURSOR_INDEX: usize = 0x00E1;

/// Work RAM offset of the active four-choice menu repeat countdown (`$00E6`).
pub const WORK_RAM_CURSOR_REPEAT_TIMER: usize = 0x00E6;

/// Work RAM offset of the four-choice menu cursor sprite Y coordinate (`$0200`).
pub const WORK_RAM_CURSOR_SPRITE_Y: usize = 0x0200;

/// Minimum work RAM byte length required to observe all documented addresses (`0x0201`).
pub const WORK_RAM_MIN_LEN: usize = WORK_RAM_CURSOR_SPRITE_Y + 1;

/// Menu cursor observation once the four-choice menu sprite is live.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CursorObservation {
    /// Cursor is active in the four-choice menu (`$00E1`, `$00E6`, `$0200`).
    Active {
        /// Current choice index (`0..=3`, work RAM `$00E1`).
        index: u8,
        /// Shared vertical repeat countdown (work RAM `$00E6`).
        repeat_timer: u8,
        /// Cursor sprite Y coordinate (`0x50 + 0x10 * index`, work RAM `$0200`).
        sprite_y: u8,
    },
    /// Menu exited on rising-edge `A`: only the hidden sprite Y (`$0200 == 0xF0`)
    /// is observed; post-exit work RAM cursor index and timer are not asserted.
    Exited {
        /// Hidden cursor sprite Y coordinate (`0xF0`, work RAM `$0200`).
        sprite_y: u8,
    },
}

/// Typed state observed at a single host boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Observation {
    /// 8-bit polled NMI clock (work RAM `$0030`, frozen on stalls).
    pub nmi_clock: u8,
    /// Player 1 held buttons (work RAM `$0035`, frozen on stalls).
    pub held: Pad,
    /// Player 1 rising-edge pressed buttons (work RAM `$0038`, frozen on stalls).
    pub pressed: Pad,
    /// Four-choice menu cursor state once live, or `None` before menu entry.
    pub cursor: Option<CursorObservation>,
}

impl Observation {
    /// Projects the candidate's current state from a [`StartMachine`].
    #[must_use]
    pub const fn from_machine(machine: &StartMachine) -> Self {
        let clock = machine.clock();
        let cursor = match machine.cursor() {
            None => None,
            Some(cursor) if cursor.is_exited() => Some(CursorObservation::Exited {
                sprite_y: cursor.sprite_y(),
            }),
            Some(cursor) => Some(CursorObservation::Active {
                index: cursor.index(),
                repeat_timer: cursor.repeat_timer(),
                sprite_y: cursor.sprite_y(),
            }),
        };
        Self {
            nmi_clock: clock.nmi_clock(),
            held: clock.held(),
            pressed: clock.pressed(),
            cursor,
        }
    }

    /// Decodes a reference observation from CPU work RAM for the cursor phase of `stage`.
    ///
    /// Returns `None` if `ram.len() < WORK_RAM_MIN_LEN`.
    ///
    /// - Before menu entry: `cursor` is `None`.
    /// - While [`StartStage::Menu`] is active: reads `$00E1`, `$00E6`, and `$0200`.
    /// - After [`StartStage::Selected`]: reads only `$0200` (hidden sprite Y), leaving
    ///   post-exit RAM index and timer unasserted.
    #[must_use]
    pub const fn from_work_ram(ram: &[u8], stage: StartStage) -> Option<Self> {
        if ram.len() < WORK_RAM_MIN_LEN {
            return None;
        }
        let cursor = match stage {
            StartStage::Menu => Some(CursorObservation::Active {
                index: ram[WORK_RAM_CURSOR_INDEX],
                repeat_timer: ram[WORK_RAM_CURSOR_REPEAT_TIMER],
                sprite_y: ram[WORK_RAM_CURSOR_SPRITE_Y],
            }),
            StartStage::Selected { .. } => Some(CursorObservation::Exited {
                sprite_y: ram[WORK_RAM_CURSOR_SPRITE_Y],
            }),
            StartStage::PowerOn
            | StartStage::Boot
            | StartStage::Intro
            | StartStage::IntroToTitle
            | StartStage::Title
            | StartStage::TitleToMenu => None,
        };
        Some(Self {
            nmi_clock: ram[WORK_RAM_NMI_CLOCK],
            held: Pad::from_serial_bits(ram[WORK_RAM_HELD]),
            pressed: Pad::from_serial_bits(ram[WORK_RAM_PRESSED]),
            cursor,
        })
    }

    /// Returns the first field where `actual` (candidate) differs from `self`
    /// (`expected`, reference), or `None` when both observations match exactly.
    #[must_use]
    pub const fn first_mismatch(self, actual: Self) -> Option<Mismatch> {
        if self.nmi_clock != actual.nmi_clock {
            return Some(Mismatch::NmiClock {
                expected: self.nmi_clock,
                actual: actual.nmi_clock,
            });
        }
        if self.held.to_serial_bits() != actual.held.to_serial_bits() {
            return Some(Mismatch::Held {
                expected: self.held,
                actual: actual.held,
            });
        }
        if self.pressed.to_serial_bits() != actual.pressed.to_serial_bits() {
            return Some(Mismatch::Pressed {
                expected: self.pressed,
                actual: actual.pressed,
            });
        }
        match (self.cursor, actual.cursor) {
            (None, None) => None,
            (
                Some(CursorObservation::Active {
                    index: expected_index,
                    repeat_timer: expected_timer,
                    sprite_y: expected_y,
                }),
                Some(CursorObservation::Active {
                    index: actual_index,
                    repeat_timer: actual_timer,
                    sprite_y: actual_y,
                }),
            ) => {
                if expected_index != actual_index {
                    Some(Mismatch::CursorIndex {
                        expected: expected_index,
                        actual: actual_index,
                    })
                } else if expected_timer != actual_timer {
                    Some(Mismatch::CursorRepeatTimer {
                        expected: expected_timer,
                        actual: actual_timer,
                    })
                } else if expected_y != actual_y {
                    Some(Mismatch::CursorSpriteY {
                        expected: expected_y,
                        actual: actual_y,
                    })
                } else {
                    None
                }
            }
            (
                Some(CursorObservation::Exited {
                    sprite_y: expected_y,
                }),
                Some(CursorObservation::Exited { sprite_y: actual_y }),
            ) => {
                if expected_y != actual_y {
                    Some(Mismatch::CursorSpriteY {
                        expected: expected_y,
                        actual: actual_y,
                    })
                } else {
                    None
                }
            }
            (expected, actual) => Some(Mismatch::CursorState { expected, actual }),
        }
    }
}

/// First field difference between reference (`expected`) and candidate (`actual`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mismatch {
    /// 8-bit polled NMI clock (`$0030`) differed.
    NmiClock {
        /// Reference NMI clock byte.
        expected: u8,
        /// Candidate NMI clock byte.
        actual: u8,
    },
    /// Player 1 held button mask (`$0035`) differed.
    Held {
        /// Reference held buttons.
        expected: Pad,
        /// Candidate held buttons.
        actual: Pad,
    },
    /// Player 1 rising-edge pressed button mask (`$0038`) differed.
    Pressed {
        /// Reference rising-edge buttons.
        expected: Pad,
        /// Candidate rising-edge buttons.
        actual: Pad,
    },
    /// Active menu cursor index (`$00E1`) differed.
    CursorIndex {
        /// Reference cursor index byte.
        expected: u8,
        /// Candidate cursor index (`0..=3`).
        actual: u8,
    },
    /// Active menu repeat countdown (`$00E6`) differed.
    CursorRepeatTimer {
        /// Reference repeat countdown byte.
        expected: u8,
        /// Candidate repeat countdown byte.
        actual: u8,
    },
    /// Menu cursor sprite Y coordinate (`$0200`) differed.
    CursorSpriteY {
        /// Reference sprite Y byte.
        expected: u8,
        /// Candidate sprite Y byte (`0x50..=0x80` while active, `0xF0` on exit).
        actual: u8,
    },
    /// Menu cursor observation phase (`None` / `Active` / `Exited`) differed.
    CursorState {
        /// Reference cursor observation phase.
        expected: Option<CursorObservation>,
        /// Candidate cursor observation phase.
        actual: Option<CursorObservation>,
    },
}

impl Mismatch {
    /// Returns the name of the mismatched observation field.
    #[must_use]
    pub const fn field(self) -> &'static str {
        match self {
            Self::NmiClock { .. } => "nmi_clock",
            Self::Held { .. } => "held",
            Self::Pressed { .. } => "pressed",
            Self::CursorIndex { .. } => "cursor_index",
            Self::CursorRepeatTimer { .. } => "cursor_repeat_timer",
            Self::CursorSpriteY { .. } => "cursor_sprite_y",
            Self::CursorState { .. } => "cursor_state",
        }
    }
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::NmiClock { expected, actual } => write!(
                f,
                "nmi_clock mismatch: expected {expected} ({expected:#04x}), actual {actual} ({actual:#04x})"
            ),
            Self::Held { expected, actual } => write!(
                f,
                "held mismatch: expected {expected} ({:#04x}), actual {actual} ({:#04x})",
                expected.to_serial_bits(),
                actual.to_serial_bits()
            ),
            Self::Pressed { expected, actual } => write!(
                f,
                "pressed mismatch: expected {expected} ({:#04x}), actual {actual} ({:#04x})",
                expected.to_serial_bits(),
                actual.to_serial_bits()
            ),
            Self::CursorIndex { expected, actual } => {
                write!(
                    f,
                    "cursor_index mismatch: expected {expected}, actual {actual}"
                )
            }
            Self::CursorRepeatTimer { expected, actual } => write!(
                f,
                "cursor_repeat_timer mismatch: expected {expected}, actual {actual}"
            ),
            Self::CursorSpriteY { expected, actual } => write!(
                f,
                "cursor_sprite_y mismatch: expected {expected:#04x}, actual {actual:#04x}"
            ),
            Self::CursorState { expected, actual } => {
                write!(
                    f,
                    "cursor_state mismatch: expected {expected:?}, actual {actual:?}"
                )
            }
        }
    }
}

/// Failure during boundary observation or comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObserveError<E> {
    /// Reading reference work RAM failed.
    WorkRam(E),
    /// Reference work RAM was shorter than [`WORK_RAM_MIN_LEN`].
    WorkRamTooShort {
        /// Byte length returned by the reference adapter.
        actual: usize,
        /// Minimum required byte length ([`WORK_RAM_MIN_LEN`]).
        min: usize,
    },
    /// First field difference between reference and candidate at this boundary.
    Mismatch(Mismatch),
}

impl<E: fmt::Display> fmt::Display for ObserveError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WorkRam(err) => write!(f, "reference work_ram read failed: {err}"),
            Self::WorkRamTooShort { actual, min } => {
                write!(
                    f,
                    "reference work_ram too short: got {actual} bytes, need at least {min}"
                )
            }
            Self::Mismatch(mismatch) => mismatch.fmt(f),
        }
    }
}

impl<E: std::error::Error> std::error::Error for ObserveError<E> {}

/// Error returned by [`verify`] and [`verify_candidate`].
///
/// Defaults the candidate error type `C` to [`StartError`] so `VerifyError<E>`
/// matches [`verify`] and [`StartCandidate`].
///
/// A mismatch is reported as
/// `RunError::Observation(pos, ObserveError::Mismatch(mismatch))`, carrying the
/// 1-based input ordinal, reference and candidate host frames in `pos`, and the
/// mismatched field with exact expected/actual values in `mismatch`.
pub type VerifyError<E, C = StartError> = RunError<E, C, ObserveError<E>>;

/// Candidate [`EmulatorBackend`] observed at each host boundary by
/// [`verify_candidate`].
pub trait Candidate: EmulatorBackend<Input = Pad> {
    /// Returns the candidate's current [`StartStage`], selecting which
    /// reference work RAM cursor fields to compare at this boundary.
    fn stage(&self) -> StartStage;

    /// Returns the candidate's current typed [`Observation`].
    fn observation(&self) -> Observation;
}

/// Candidate [`EmulatorBackend`] wrapping [`StartMachine`] with zero oracle feedback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StartCandidate {
    machine: StartMachine,
}

impl StartCandidate {
    /// Creates a power-on candidate for `condition`.
    #[must_use]
    pub const fn new(condition: StartupCondition) -> Self {
        Self {
            machine: StartMachine::new(condition),
        }
    }

    /// Creates a power-on candidate by classifying an optional 8,192-byte save image.
    ///
    /// # Errors
    ///
    /// Returns [`SaveError::InvalidLength`] when `save` is `Some(bytes)` with
    /// length other than [`audible_core::SAVE_RAM_LEN`].
    pub fn from_save(save: Option<&[u8]>, classifier: &SaveClassifier) -> Result<Self, SaveError> {
        Ok(Self {
            machine: StartMachine::from_save(save, classifier)?,
        })
    }

    /// Returns the wrapped [`StartMachine`].
    #[must_use]
    pub const fn machine(&self) -> &StartMachine {
        &self.machine
    }

    /// Returns the candidate's current typed [`Observation`].
    #[must_use]
    pub const fn observation(&self) -> Observation {
        Observation::from_machine(&self.machine)
    }
}

impl EmulatorBackend for StartCandidate {
    type Input = Pad;
    type Error = StartError;

    fn identity(&self) -> Identity<'_> {
        Identity {
            producer: "audible-core::StartMachine",
            boundary: "host frame",
        }
    }

    fn host_frame(&self) -> u64 {
        self.machine.clock().host_frame()
    }

    fn advance(&mut self, input: &Self::Input) -> Result<(), Self::Error> {
        self.machine.step(*input).map(|_| ())
    }
}

impl Candidate for StartCandidate {
    fn stage(&self) -> StartStage {
        self.machine.stage()
    }

    fn observation(&self) -> Observation {
        Observation::from_machine(&self.machine)
    }
}

/// Inclusive boundaries on which the active cursor fields were checked.
/// Position ordinals start at one for each call. Host frames keep their
/// original anchors, including when a verification resumes mid-menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorSpan {
    /// First index, timer and sprite check in this call.
    pub first: Position,
    /// Last such check, before any exit check.
    pub last: Position,
}

/// Summary returned when every input boundary matches between reference and candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verified {
    /// Last verified input ordinal and reference/candidate host frames.
    pub position: Position,
    /// Boundaries with cursor index, timer and sprite evidence. A boot-only
    /// prefix or an exit-only call has no such span.
    pub active_cursor: Option<CursorSpan>,
    /// Candidate stage after the last verified host boundary. An exit checks
    /// the hidden sprite. It does not establish a destination screen.
    pub stage: StartStage,
    /// Typed observation at the last verified host boundary.
    pub observation: Observation,
}

/// Verifies a fresh power-on [`StartMachine`] for `condition` against `reference`
/// across dense per-host-frame `inputs`.
///
/// # Errors
///
/// Stops on the first failure without advancing either host again and returns
/// [`VerifyError`].
pub fn verify<R>(
    reference: &mut R,
    condition: StartupCondition,
    inputs: impl IntoIterator<Item = Pad>,
) -> Result<Verified, VerifyError<R::Error>>
where
    R: WorkRam<Input = Pad>,
{
    let mut candidate = StartCandidate::new(condition);
    verify_candidate(reference, &mut candidate, inputs)
}

/// Verifies an existing [`Candidate`] against `reference` across dense
/// per-host-frame `inputs` using [`lockstep::by_boundary`] and [`lockstep::run`].
///
/// # Errors
///
/// Stops on the first failure without advancing either host again and returns
/// [`VerifyError`].
pub fn verify_candidate<R, C>(
    reference: &mut R,
    candidate: &mut C,
    inputs: impl IntoIterator<Item = Pad>,
) -> Result<Verified, VerifyError<R::Error, C::Error>>
where
    R: WorkRam<Input = Pad>,
    C: Candidate,
{
    let mut ram = Vec::new();
    let mut active_cursor = None;
    let position = lockstep::run(
        lockstep::by_boundary(reference),
        lockstep::by_boundary(candidate),
        inputs,
        NonZeroU32::MIN,
        |pos, reference, candidate| {
            ram.clear();
            reference
                .work_ram(&mut ram)
                .map_err(ObserveError::WorkRam)?;
            let actual = candidate.observation();
            let expected = Observation::from_work_ram(&ram, candidate.stage()).ok_or(
                ObserveError::WorkRamTooShort {
                    actual: ram.len(),
                    min: WORK_RAM_MIN_LEN,
                },
            )?;
            if let Some(mismatch) = expected.first_mismatch(actual) {
                return Err(ObserveError::Mismatch(mismatch));
            }
            if matches!(expected.cursor, Some(CursorObservation::Active { .. })) {
                active_cursor
                    .get_or_insert(CursorSpan {
                        first: pos,
                        last: pos,
                    })
                    .last = pos;
            }
            Ok(())
        },
    )?;

    Ok(Verified {
        position,
        active_cursor,
        stage: candidate.stage(),
        observation: candidate.observation(),
    })
}
