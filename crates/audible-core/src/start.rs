//! Player 1 input timing from power-on through the first menu selection.
//!
//! Call [`StartMachine::step`] once per host frame. The machine decides when to
//! poll, using the initial [`StartupCondition`] and elapsed time within each
//! stage. [`PadClock`] holds the last sample during stalls. [`FourChoiceCursor`]
//! takes over on the first frame after [`StartEvent::MenuEntered`].
//!
//! Callers can supply [`StartupCondition`] directly via [`StartMachine::new`] or
//! classify an optional 8,192-byte save-RAM image with [`crate::SaveClassifier`]
//! and [`StartMachine::from_save`]. See [`StartError`] for inputs and transitions
//! outside the measured sequence.

use std::fmt;

use crate::clock::{ClockStep, PadClock, PadSample};
use crate::menu::{CursorEvent, FourChoiceCursor};
use crate::pad::Pad;
use crate::save::{SaveClassifier, SaveError};

/// Consecutive unpolled frames immediately after power-on (`t = 0..=4`).
pub const POWER_ON_STALL_FRAMES: u8 = 5;

/// Polled boot frames for valid existing save data before its completion stall.
pub const BOOT_POLLS_VALID_EXISTING: u8 = 13;

/// Polled boot frames for absent, blank, or invalid-header save data before its completion stall.
pub const BOOT_POLLS_INITIAL_OR_BAD_HEADER: u8 = 42;

/// Polled boot frames for intact-header corrupted-payload save data before its completion stall.
pub const BOOT_POLLS_CORRUPTED_PAYLOAD: u8 = 54;

/// First 1-based stage-relative intro frame on which rising skip input is accepted (`T_boot + 6`).
pub const INTRO_SKIP_ACCEPT_OFFSET: u16 = 6;

/// Stage-relative 1-based intro offsets that execute natural cutscene stalls.
pub const INTRO_NATURAL_STALL_OFFSETS: [u16; 6] = [514, 848, 850, 1605, 1750, 1751];

/// Stage-relative 1-based intro offset where unmodeled demo/attract mode begins (`T_boot + 1879`).
pub const INTRO_DEMO_ENTRY_OFFSET: u16 = 1879;

/// Frames in the intro-to-title transition after an accepted skip (`+1` poll, `+2..=+3` stalls).
pub const INTRO_SKIP_TRANSITION_FRAMES: u8 = 3;

/// Polled title frames after entering the title screen before confirm input is accepted.
pub const TITLE_LOCKOUT_TICKS: u8 = 8;

/// Frames in the title-to-menu transition (`+1..=+131`; first active menu tick is `+132`).
pub const TITLE_TO_MENU_FRAMES: u8 = 131;

/// Stage-relative 1-based title-to-menu offsets that stall (`+122` and `+124`).
pub const TITLE_TO_MENU_STALL_OFFSETS: [u8; 2] = [122, 124];

const INTRO_SKIP_MASK: Pad = Pad::A.union(Pad::B).union(Pad::SELECT).union(Pad::START);
const TITLE_CONFIRM_MASK: Pad = Pad::A.union(Pad::START);
const TITLE_ALT_BRANCH_MASK: Pad = Pad::B.union(Pad::LEFT);

/// Save-storage classification at power-on.
///
/// Pass a known condition directly to [`StartMachine::new`], or classify an
/// optional 8,192-byte save-RAM image with [`SaveClassifier`] and
/// [`StartMachine::from_save`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StartupCondition {
    /// Absent, blank (`0x00`/`0xFF`), or invalid 7-byte header save storage.
    ///
    /// Completes boot after [`BOOT_POLLS_INITIAL_OR_BAD_HEADER`] (`42`) polled
    /// frames plus one completion stall (`T_boot = 47`), invariant to boot-window
    /// controller input.
    InitialOrBadHeader,
    /// Intact 7-byte header with corrupted checksum or protected payload.
    ///
    /// Completes boot after [`BOOT_POLLS_CORRUPTED_PAYLOAD`] (`54`) polled frames
    /// plus one completion stall (`T_boot = 59`), invariant to boot-window
    /// controller input.
    CorruptedPayload,
    /// Valid initialized or gameplay-modified save storage.
    ///
    /// Completes boot after [`BOOT_POLLS_VALID_EXISTING`] (`13`) polled frames
    /// plus one completion stall (`T_boot = 18`) within its verified quiet-boot
    /// boundary (`<= 1` constant-mask input pulse during the `13` boot polls).
    ValidExisting,
}

impl StartupCondition {
    /// Returns the number of polled boot frames before the boot-completion stall.
    #[must_use]
    pub const fn boot_polled_ticks(self) -> u8 {
        match self {
            Self::InitialOrBadHeader => BOOT_POLLS_INITIAL_OR_BAD_HEADER,
            Self::CorruptedPayload => BOOT_POLLS_CORRUPTED_PAYLOAD,
            Self::ValidExisting => BOOT_POLLS_VALID_EXISTING,
        }
    }
}

/// Coarse stage of [`StartMachine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StartStage {
    /// Initial power-on unpolled window (`5` consecutive stalls).
    PowerOn,
    /// Save-storage boot polls followed by the boot-completion stall.
    Boot,
    /// Pre-demo intro cutscene (`+1..=+1878` relative to `T_boot`).
    Intro,
    /// Intro-skip transition (`+1` poll, `+2..=+3` stalls).
    IntroToTitle,
    /// Title screen (`8` lockout polls, then active confirm).
    Title,
    /// Title-to-menu transition (`+1..=+131`; stalls at `+122` and `+124`).
    TitleToMenu,
    /// First interactive four-choice menu (`T_menu` onward until selection).
    Menu,
    /// Selection boundary reached via rising-edge `A` in the four-choice menu.
    Selected {
        /// Selected choice index (`0..=3`).
        selected: u8,
    },
}

/// High-level boundary or menu event emitted by [`StartMachine::step`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StartEvent {
    /// No stage transition or active menu step occurred on this host frame.
    None,
    /// Final power-on stall completed; boot polling starts on the next host frame.
    PowerOnCompleted,
    /// Boot-completion stall finished; the pre-demo intro starts on the next frame.
    BootCompleted,
    /// Rising `A | B | Select | Start` accepted in intro; skip transition started.
    IntroSkipped,
    /// Intro-skip transition completed; the title screen starts on the next frame.
    TitleEntered,
    /// Rising `A | Start` accepted on title; menu transition started.
    TitleConfirmed,
    /// Final title-to-menu frame (`+131`) completed; cursor sprite appeared (`0x50`)
    /// and the next host frame is the first active menu input tick (`T_menu`).
    MenuEntered,
    /// Active four-choice menu processed this host frame.
    Menu(CursorEvent),
}

/// Snapshot produced by advancing [`StartMachine`] by one host frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StartStep {
    /// Controller and 8-bit NMI clock snapshot produced by [`PadClock`].
    pub sample: PadSample,
    /// Stage that executed on this host frame.
    pub stage: StartStage,
    /// Stage active after this host frame completes (ready for the next step).
    pub next_stage: StartStage,
    /// Boundary or menu cursor event produced on this host frame.
    pub event: StartEvent,
    /// Cursor sprite Y after this frame (`Some(0x50..=0x80)` once visible at
    /// `TitleToMenu` frame `+131` and while active in `Menu`, `Some(0xF0)` on
    /// menu exit, `None` earlier).
    pub cursor_sprite_y: Option<u8>,
}

/// Error returned by [`StartMachine::step`]. State is never mutated on error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StartError {
    /// Stepping after the four-choice menu exited; destination screens are out of scope.
    AlreadySelected {
        /// Choice index (`0..=3`) already selected.
        selected: u8,
    },
    /// Opposite directional buttons (`Up|Down` or `Left|Right`) were set simultaneously.
    ImpossibleDpad(Pad),
    /// [`StartupCondition::ValidExisting`] received more than one constant-mask
    /// input pulse during its `13` polled boot frames, where sub-frame cycle timing
    /// shifts the boot stall outside this frame-level model.
    ValidBootInputWindowExceeded {
        /// Controller mask that crossed the quiet-boot boundary.
        pad: Pad,
    },
    /// Pre-demo intro reached offset `+1879` without skipping; demo/attract mode is
    /// outside the verified pre-demo state machine.
    DemoModeUnsupported,
    /// Active title screen received the `B | Left` alternate-branch trigger, which
    /// leaves title for an unmodeled non-menu screen.
    UnsupportedTitleBranch,
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::AlreadySelected { selected } => {
                write!(f, "menu already exited with selection {selected}")
            }
            Self::ImpossibleDpad(pad) => write!(f, "impossible opposite d-pad buttons: {pad}"),
            Self::ValidBootInputWindowExceeded { pad } => write!(
                f,
                "valid-existing boot window allows at most one constant input pulse (rejected {pad})"
            ),
            Self::DemoModeUnsupported => {
                f.write_str("pre-demo intro expired into unmodeled demo/attract mode")
            }
            Self::UnsupportedTitleBranch => {
                f.write_str("title screen B|Left alternate branch is outside the menu model")
            }
        }
    }
}

impl std::error::Error for StartError {}

/// Quiet-boot input guard for [`StartupCondition::ValidExisting`] across its 13 boot polls.
///
/// Permits `0` pulses or `1` contiguous constant-mask pulse (`EMPTY -> X -> EMPTY`
/// or `EMPTY -> X` held through boot completion) and rejects any second pulse or
/// mid-hold mask change before frame-17 stall timing becomes unproven.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ValidBootGuard {
    Idle,
    Active(Pad),
    Released,
}

impl ValidBootGuard {
    const fn check_and_next(self, raw_pad: Pad) -> Option<Self> {
        match self {
            Self::Idle => {
                if raw_pad.is_empty() {
                    Some(Self::Idle)
                } else {
                    Some(Self::Active(raw_pad))
                }
            }
            Self::Active(held) => {
                if raw_pad.is_empty() {
                    Some(Self::Released)
                } else if raw_pad.to_serial_bits() == held.to_serial_bits() {
                    Some(Self::Active(held))
                } else {
                    None
                }
            }
            Self::Released => {
                if raw_pad.is_empty() {
                    Some(Self::Released)
                } else {
                    None
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum StageState {
    PowerOn {
        stalls_done: u8,
    },
    Boot {
        polls_done: u8,
        valid_guard: Option<ValidBootGuard>,
    },
    Intro {
        next_offset: u16,
    },
    IntroToTitle {
        next_offset: u8,
    },
    Title {
        lockout_remaining: u8,
        elapsed_frames: u32,
    },
    TitleToMenu {
        next_offset: u8,
        title_elapsed: u32,
    },
    Menu(FourChoiceCursor),
    Selected(FourChoiceCursor),
}

impl StageState {
    const fn coarse(&self) -> StartStage {
        match *self {
            Self::PowerOn { .. } => StartStage::PowerOn,
            Self::Boot { .. } => StartStage::Boot,
            Self::Intro { .. } => StartStage::Intro,
            Self::IntroToTitle { .. } => StartStage::IntroToTitle,
            Self::Title { .. } => StartStage::Title,
            Self::TitleToMenu { .. } => StartStage::TitleToMenu,
            Self::Menu(_) => StartStage::Menu,
            Self::Selected(cursor) => StartStage::Selected {
                selected: cursor.index(),
            },
        }
    }
}

/// Deterministic state machine from power-on through first four-choice menu selection.
///
/// Driven solely by `(StartupCondition, Pad)`. Internally owns [`PadClock`] and
/// [`FourChoiceCursor`] and derives every `Poll` vs `Stall` decision from
/// stage-relative timers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StartMachine {
    condition: StartupCondition,
    clock: PadClock,
    state: StageState,
}

impl StartMachine {
    /// Creates a power-on state machine for `condition`.
    #[must_use]
    pub const fn new(condition: StartupCondition) -> Self {
        Self {
            condition,
            clock: PadClock::new(),
            state: StageState::PowerOn { stalls_done: 0 },
        }
    }

    /// Creates a power-on state machine by classifying an optional 8,192-byte
    /// save-RAM image with `classifier`.
    ///
    /// `None` boots under [`StartupCondition::InitialOrBadHeader`].
    ///
    /// # Errors
    ///
    /// Returns [`SaveError::InvalidLength`] when `save` is `Some(bytes)` with
    /// length other than [`crate::SAVE_RAM_LEN`] (`8,192`).
    pub fn from_save(save: Option<&[u8]>, classifier: &SaveClassifier) -> Result<Self, SaveError> {
        Ok(Self::new(classifier.classify(save)?))
    }

    /// Resets the state machine to power-on under `condition`.
    pub fn reset(&mut self, condition: StartupCondition) {
        *self = Self::new(condition);
    }

    /// Returns the configured [`StartupCondition`].
    #[must_use]
    pub const fn startup_condition(&self) -> StartupCondition {
        self.condition
    }

    /// Returns the current [`StartStage`] (the stage that will execute on the next step).
    #[must_use]
    pub const fn stage(&self) -> StartStage {
        self.state.coarse()
    }

    /// Returns the internal [`PadClock`].
    #[must_use]
    pub const fn clock(&self) -> &PadClock {
        &self.clock
    }

    /// Returns the number of frames elapsed since entering [`StartStage::Title`]
    /// (available while on `Title` or `TitleToMenu`), or `None` on other stages.
    #[must_use]
    pub const fn title_frames(&self) -> Option<u32> {
        match self.state {
            StageState::Title { elapsed_frames, .. } => Some(elapsed_frames),
            StageState::TitleToMenu { title_elapsed, .. } => Some(title_elapsed),
            _ => None,
        }
    }

    /// Returns the active or exited [`FourChoiceCursor`] once the menu sprite is live
    /// (after `TitleToMenu` frame `+131`), or `None` earlier.
    #[must_use]
    pub const fn cursor(&self) -> Option<&FourChoiceCursor> {
        match &self.state {
            StageState::Menu(cursor) | StageState::Selected(cursor) => Some(cursor),
            StageState::PowerOn { .. }
            | StageState::Boot { .. }
            | StageState::Intro { .. }
            | StageState::IntroToTitle { .. }
            | StageState::Title { .. }
            | StageState::TitleToMenu { .. } => None,
        }
    }

    /// Returns the selected four-choice index (`0..=3`) once exited, or `None` before exit.
    #[must_use]
    pub const fn selected(&self) -> Option<u8> {
        match self.state {
            StageState::Selected(cursor) => Some(cursor.index()),
            _ => None,
        }
    }

    fn clock_step(&self) -> ClockStep {
        let stalled = match self.state {
            StageState::PowerOn { .. } => true,
            StageState::Boot { polls_done, .. } => polls_done == self.condition.boot_polled_ticks(),
            StageState::Intro { next_offset } => INTRO_NATURAL_STALL_OFFSETS.contains(&next_offset),
            StageState::IntroToTitle { next_offset } => next_offset > 1,
            StageState::TitleToMenu { next_offset, .. } => {
                TITLE_TO_MENU_STALL_OFFSETS.contains(&next_offset)
            }
            StageState::Title { .. } | StageState::Menu(_) | StageState::Selected(_) => false,
        };
        if stalled {
            ClockStep::Stall
        } else {
            ClockStep::Poll
        }
    }

    /// Advances the state machine by one host frame for Player 1 `raw_pad`.
    ///
    /// # Errors
    ///
    /// Returns [`StartError`] without mutating state when already exited, when
    /// `raw_pad` has opposite D-pad bits, or when an unsupported causal boundary
    /// is reached (`ValidExisting` multi-pulse boot race, post-1878 demo mode,
    /// or active title `B | Left`).
    pub fn step(&mut self, raw_pad: Pad) -> Result<StartStep, StartError> {
        if let StageState::Selected(cursor) = self.state {
            return Err(StartError::AlreadySelected {
                selected: cursor.index(),
            });
        }
        if raw_pad.has_opposite_dpad() {
            return Err(StartError::ImpossibleDpad(raw_pad));
        }

        use StageState::*;
        let stage = self.stage();
        // Advance a copy so a rejected input leaves the clock and stage in sync.
        let mut clock = self.clock;
        let sample = clock.step(raw_pad, self.clock_step());
        let (next_state, event) = match self.state {
            PowerOn { stalls_done } if stalls_done + 1 == POWER_ON_STALL_FRAMES => {
                let valid_guard = (self.condition == StartupCondition::ValidExisting)
                    .then_some(ValidBootGuard::Idle);
                (
                    Boot {
                        polls_done: 0,
                        valid_guard,
                    },
                    StartEvent::PowerOnCompleted,
                )
            }
            PowerOn { stalls_done } => (
                PowerOn {
                    stalls_done: stalls_done + 1,
                },
                StartEvent::None,
            ),
            Boot { .. } if sample.step == ClockStep::Stall => {
                (Intro { next_offset: 1 }, StartEvent::BootCompleted)
            }
            Boot {
                polls_done,
                valid_guard,
            } => {
                let valid_guard = valid_guard
                    .map(|guard| {
                        guard
                            .check_and_next(sample.held)
                            .ok_or(StartError::ValidBootInputWindowExceeded { pad: raw_pad })
                    })
                    .transpose()?;
                (
                    Boot {
                        polls_done: polls_done + 1,
                        valid_guard,
                    },
                    StartEvent::None,
                )
            }
            Intro { next_offset } if next_offset >= INTRO_DEMO_ENTRY_OFFSET => {
                return Err(StartError::DemoModeUnsupported);
            }
            // A stall preserves the previous poll's rising bits without delivering them again.
            Intro { next_offset }
                if next_offset >= INTRO_SKIP_ACCEPT_OFFSET
                    && sample.step == ClockStep::Poll
                    && sample.pressed.intersects(INTRO_SKIP_MASK) =>
            {
                (IntroToTitle { next_offset: 1 }, StartEvent::IntroSkipped)
            }
            Intro { next_offset } => (
                Intro {
                    next_offset: next_offset + 1,
                },
                StartEvent::None,
            ),
            IntroToTitle { next_offset } if next_offset == INTRO_SKIP_TRANSITION_FRAMES => (
                Title {
                    lockout_remaining: TITLE_LOCKOUT_TICKS,
                    elapsed_frames: 0,
                },
                StartEvent::TitleEntered,
            ),
            IntroToTitle { next_offset } => (
                IntroToTitle {
                    next_offset: next_offset + 1,
                },
                StartEvent::None,
            ),
            Title {
                lockout_remaining: 0,
                elapsed_frames,
            } => {
                let next_elapsed = elapsed_frames.saturating_add(1);
                if sample.pressed.intersects(TITLE_CONFIRM_MASK) {
                    (
                        TitleToMenu {
                            next_offset: 1,
                            title_elapsed: next_elapsed,
                        },
                        StartEvent::TitleConfirmed,
                    )
                } else if sample.held == TITLE_ALT_BRANCH_MASK {
                    return Err(StartError::UnsupportedTitleBranch);
                } else {
                    (
                        Title {
                            lockout_remaining: 0,
                            elapsed_frames: next_elapsed,
                        },
                        StartEvent::None,
                    )
                }
            }
            Title {
                lockout_remaining,
                elapsed_frames,
            } => (
                Title {
                    lockout_remaining: lockout_remaining - 1,
                    elapsed_frames: elapsed_frames.saturating_add(1),
                },
                StartEvent::None,
            ),
            TitleToMenu { next_offset, .. } if next_offset == TITLE_TO_MENU_FRAMES => {
                (Menu(FourChoiceCursor::new()), StartEvent::MenuEntered)
            }
            TitleToMenu {
                next_offset,
                title_elapsed,
            } => (
                TitleToMenu {
                    next_offset: next_offset + 1,
                    title_elapsed,
                },
                StartEvent::None,
            ),
            Menu(mut cursor) => {
                let event = cursor
                    .step(sample)
                    .expect("an active cursor accepts a validated poll from PadClock");
                let state = if cursor.is_exited() {
                    Selected(cursor)
                } else {
                    Menu(cursor)
                };
                (state, StartEvent::Menu(event))
            }
            Selected(_) => unreachable!("checked above"),
        };
        self.state = next_state;
        self.clock = clock;
        let next_stage = self.state.coarse();
        let cursor_sprite_y = self.cursor().map(FourChoiceCursor::sprite_y);
        Ok(StartStep {
            sample,
            stage,
            next_stage,
            event,
            cursor_sprite_y,
        })
    }
}
