//! Four-choice (`0..=3`) menu cursor with a shared level-sensitive vertical
//! repeat timer and rising-edge `A` exit.

use std::fmt;

use crate::clock::{ClockStep, PadSample};
use crate::pad::Pad;

/// Number of entries in the four-choice menu (`0..=3`).
pub const CHOICE_COUNT: u8 = 4;

/// Cursor sprite Y origin for choice `0` (`0x50`).
pub const CURSOR_SPRITE_Y_BASE: u8 = 0x50;

/// Vertical sprite stride between adjacent menu choices (`0x10`).
pub const CURSOR_SPRITE_Y_STEP: u8 = 0x10;

/// Cursor sprite Y value written when the menu exits and hides the cursor (`0xF0`).
pub const CURSOR_SPRITE_Y_HIDDEN: u8 = 0xF0;

/// Shared vertical repeat countdown loaded after a zero-timer step (`20` polled ticks).
pub const REPEAT_INITIAL_TICKS: u8 = 20;

/// Shared vertical repeat countdown loaded after each repeat step (`8` polled ticks).
pub const REPEAT_INTERVAL_TICKS: u8 = 8;

/// Outcome of stepping [`FourChoiceCursor`] on one host frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CursorEvent {
    /// Host frame stalled (unpolled); cursor index and repeat timer stayed frozen.
    Stalled,
    /// Polled tick caused no cursor movement or menu exit.
    Unchanged,
    /// Polled tick moved the cursor to `index` (`0..=3`) without exiting.
    Moved {
        /// New cursor index (`0..=3`).
        index: u8,
        /// `true` when triggered by countdown expiration (`+20`, then `+8`),
        /// `false` on a zero-timer step (initial press or pre-held entry).
        repeated: bool,
    },
    /// Rising-edge `A` exited the menu after vertical navigation and hid the cursor sprite.
    Exited {
        /// Post-navigation selected choice index (`0..=3`).
        selected: u8,
    },
}

/// Error returned by [`FourChoiceCursor::step`]. Cursor state is never mutated on error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CursorError {
    /// `step` was called after the menu already exited; post-exit behavior is
    /// not modeled until [`FourChoiceCursor::reset`] is called.
    AlreadyExited,
    /// `pressed` contained button bits that were not set in `held`.
    InvalidSample {
        /// Sampled held buttons.
        held: Pad,
        /// Sampled rising-edge buttons.
        pressed: Pad,
    },
    /// Opposite directional buttons (`Up|Down` or `Left|Right`) were set simultaneously.
    ImpossibleDpad(Pad),
}

impl fmt::Display for CursorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::AlreadyExited => f.write_str("menu cursor already exited"),
            Self::InvalidSample { held, pressed } => {
                write!(f, "pressed ({pressed}) is not a subset of held ({held})")
            }
            Self::ImpossibleDpad(pad) => write!(f, "impossible opposite d-pad buttons: {pad}"),
        }
    }
}

impl std::error::Error for CursorError {}

/// Four-choice (`0..=3`) menu cursor with shared vertical auto-repeat and `A`-edge exit.
///
/// Per polled tick (in strict order):
/// 1. Level-sensitive vertical navigation on `held & (Up | Down)` with one shared
///    `u8` countdown timer (`0` on entry):
///    - No vertical button held clears `repeat_timer = 0`.
///    - `Down` (`+1 mod 4`) or `Up` (`+3 mod 4`) moves immediately and loads `20`
///      when `repeat_timer == 0` (including pre-held entry); otherwise decrements
///      `repeat_timer` and moves on reaching `0`, reloading `8` (so 0-gap
///      `Down`<->`Up` reversals keep counting down the shared timer).
///    - Allowed diagonals and overlaid non-vertical buttons do not disturb the timer.
/// 2. Rising-edge `A` (`pressed & A`) exits immediately after navigation, recording
///    the post-step selection and hiding `sprite_y()` to [`CURSOR_SPRITE_Y_HIDDEN`].
///
/// Stalls freeze all state. Opposite D-pad combinations (`Up|Down`, `Left|Right`)
/// and any step after exit return [`CursorError`] without mutating state.
/// Post-exit destination-screen behavior is intentionally left to the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct FourChoiceCursor {
    index: u8,
    repeat_timer: u8,
    exited: bool,
}

impl FourChoiceCursor {
    /// Creates an active cursor at choice `0` with `repeat_timer == 0`.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            index: 0,
            repeat_timer: 0,
            exited: false,
        }
    }

    /// Creates an active cursor at `index` when `index < CHOICE_COUNT`, or `None` otherwise.
    #[must_use]
    pub const fn at(index: u8) -> Option<Self> {
        if index < CHOICE_COUNT {
            Some(Self {
                index,
                repeat_timer: 0,
                exited: false,
            })
        } else {
            None
        }
    }

    /// Returns the current choice index (`0..=3`), or the selected index once exited.
    #[must_use]
    pub const fn index(&self) -> u8 {
        self.index
    }

    /// Returns the shared vertical repeat countdown (`0` at entry or after neutral).
    #[must_use]
    pub const fn repeat_timer(&self) -> u8 {
        self.repeat_timer
    }

    /// Returns the cursor sprite Y (`0x50 + 0x10 * index` while active, `0xF0` once exited).
    #[must_use]
    pub const fn sprite_y(&self) -> u8 {
        if self.exited {
            CURSOR_SPRITE_Y_HIDDEN
        } else {
            CURSOR_SPRITE_Y_BASE + CURSOR_SPRITE_Y_STEP * self.index
        }
    }

    /// Returns `true` once rising-edge `A` has exited the menu.
    #[must_use]
    pub const fn is_exited(&self) -> bool {
        self.exited
    }

    /// Returns the selected choice index (`0..=3`) once exited, or `None` while active.
    #[must_use]
    pub const fn selected(&self) -> Option<u8> {
        if self.exited { Some(self.index) } else { None }
    }

    /// Resets the cursor to active choice `0` with `repeat_timer == 0`.
    pub fn reset(&mut self) {
        self.index = 0;
        self.repeat_timer = 0;
        self.exited = false;
    }

    /// Advances the cursor by one host frame from a [`PadSample`].
    ///
    /// # Errors
    ///
    /// Returns [`CursorError`] without modifying state if the cursor already
    /// exited, `sample` is inconsistent, or `sample.held` has opposite D-pad bits.
    pub fn step(&mut self, sample: PadSample) -> Result<CursorEvent, CursorError> {
        if self.exited {
            return Err(CursorError::AlreadyExited);
        }
        if !sample.held.contains(sample.pressed) {
            return Err(CursorError::InvalidSample {
                held: sample.held,
                pressed: sample.pressed,
            });
        }
        if sample.held.has_opposite_dpad() {
            return Err(CursorError::ImpossibleDpad(sample.held));
        }
        if sample.step == ClockStep::Stall {
            return Ok(CursorEvent::Stalled);
        }

        let vertical_step = self.step_vertical(sample.held);

        if sample.pressed.contains(Pad::A) {
            self.exited = true;
            return Ok(CursorEvent::Exited {
                selected: self.index,
            });
        }

        Ok(match vertical_step {
            Some(repeated) => CursorEvent::Moved {
                index: self.index,
                repeated,
            },
            None => CursorEvent::Unchanged,
        })
    }

    fn step_vertical(&mut self, held: Pad) -> Option<bool> {
        let delta = if held.contains(Pad::DOWN) {
            1
        } else if held.contains(Pad::UP) {
            CHOICE_COUNT - 1
        } else {
            self.repeat_timer = 0;
            return None;
        };

        let repeated = self.repeat_timer != 0;
        if repeated {
            self.repeat_timer -= 1;
            if self.repeat_timer != 0 {
                return None;
            }
        }
        self.index = (self.index + delta) % CHOICE_COUNT;
        self.repeat_timer = if repeated {
            REPEAT_INTERVAL_TICKS
        } else {
            REPEAT_INITIAL_TICKS
        };
        Some(repeated)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CHOICE_COUNT, CURSOR_SPRITE_Y_HIDDEN, CursorError, CursorEvent, FourChoiceCursor,
        REPEAT_INITIAL_TICKS, REPEAT_INTERVAL_TICKS,
    };
    use crate::clock::{ClockStep, PadClock, PadSample};
    use crate::pad::Pad;

    fn collect_moves(
        clock: &mut PadClock,
        cursor: &mut FourChoiceCursor,
        pads: impl IntoIterator<Item = Pad>,
    ) -> Vec<(usize, bool, u8)> {
        let mut moves = Vec::new();
        for (tick, pad) in pads.into_iter().enumerate() {
            if let CursorEvent::Moved { index, repeated } =
                cursor.step(clock.poll(pad)).expect("valid step")
            {
                moves.push((tick, repeated, index));
            }
        }
        moves
    }

    #[test]
    fn down_and_up_wrap_four_choices_and_sprite_y() {
        let mut clock = PadClock::new();
        let mut cursor = FourChoiceCursor::new();
        assert_eq!(
            (cursor.index(), cursor.sprite_y(), cursor.selected()),
            (0, 0x50, None)
        );
        assert!(FourChoiceCursor::at(CHOICE_COUNT).is_none());
        assert_eq!(FourChoiceCursor::at(3).unwrap().sprite_y(), 0x80);

        for (dir, expected) in [
            (Pad::DOWN, [(1, 0x60), (2, 0x70), (3, 0x80), (0, 0x50)]),
            (Pad::UP, [(3, 0x80), (2, 0x70), (1, 0x60), (0, 0x50)]),
        ] {
            for (idx, y) in expected {
                assert_eq!(
                    cursor.step(clock.poll(dir)).unwrap(),
                    CursorEvent::Moved {
                        index: idx,
                        repeated: false
                    }
                );
                assert_eq!((cursor.index(), cursor.sprite_y()), (idx, y));
                assert_eq!(cursor.repeat_timer(), REPEAT_INITIAL_TICKS);
                assert_eq!(
                    cursor.step(clock.poll(Pad::EMPTY)).unwrap(),
                    CursorEvent::Unchanged
                );
                assert_eq!(cursor.repeat_timer(), 0);
            }
        }
    }

    #[test]
    fn down_and_up_holds_repeat_at_20_then_every_8_polled_ticks() {
        let t0 = usize::from(REPEAT_INITIAL_TICKS);
        let dt = usize::from(REPEAT_INTERVAL_TICKS);

        for (dir, seq) in [(Pad::DOWN, [1u8, 2, 3, 0, 1]), (Pad::UP, [3u8, 2, 1, 0, 3])] {
            let mut clock = PadClock::new();
            let mut cursor = FourChoiceCursor::new();
            let moves = collect_moves(&mut clock, &mut cursor, std::iter::repeat_n(dir, 46));
            assert_eq!(
                moves,
                vec![
                    (0, false, seq[0]),
                    (t0, true, seq[1]),
                    (t0 + dt, true, seq[2]),
                    (t0 + 2 * dt, true, seq[3]),
                    (t0 + 3 * dt, true, seq[4]),
                ]
            );
        }
    }

    #[test]
    fn preheld_vertical_steps_immediately_on_entry_and_repeats() {
        for (dir, expected) in [(Pad::DOWN, [1u8, 2, 3]), (Pad::UP, [3u8, 2, 1])] {
            let mut clock = PadClock::new();
            // Pre-held before menu entry so pressed is EMPTY on entry tick.
            clock.poll(dir);
            clock.poll(dir);

            let mut cursor = FourChoiceCursor::new();
            let entry = clock.poll(dir);
            assert_eq!(entry.pressed, Pad::EMPTY);
            assert_eq!(
                cursor.step(entry).unwrap(),
                CursorEvent::Moved {
                    index: expected[0],
                    repeated: false
                }
            );
            assert_eq!(cursor.repeat_timer(), REPEAT_INITIAL_TICKS);

            let later = collect_moves(&mut clock, &mut cursor, std::iter::repeat_n(dir, 30));
            assert_eq!(
                later,
                vec![
                    (usize::from(REPEAT_INITIAL_TICKS) - 1, true, expected[1]),
                    (
                        usize::from(REPEAT_INITIAL_TICKS + REPEAT_INTERVAL_TICKS) - 1,
                        true,
                        expected[2]
                    ),
                ]
            );
        }
    }

    #[test]
    fn zero_gap_reversals_share_repeat_timer_without_extra_step() {
        for (first, second, after_first, after_flip_1, after_flip_2) in [
            (Pad::DOWN, Pad::UP, 1u8, 0u8, 3u8),
            (Pad::UP, Pad::DOWN, 3u8, 0u8, 1u8),
        ] {
            // Reversal at k = 1, 10, 19: never steps on the flip tick; steps at t = 20, then 28.
            for flip_tick in [1usize, 10, 19] {
                let mut clock = PadClock::new();
                let mut cursor = FourChoiceCursor::new();
                let mut seq = vec![first; flip_tick];
                seq.resize(30, second);
                let moves = collect_moves(&mut clock, &mut cursor, seq);
                assert_eq!(
                    moves,
                    vec![
                        (0, false, after_first),
                        (20, true, after_flip_1),
                        (28, true, after_flip_2),
                    ],
                    "flip_tick={flip_tick}"
                );
            }

            // Reversal on exact repeat tick k = 20 steps in the new direction and reloads 8.
            let mut clock = PadClock::new();
            let mut cursor = FourChoiceCursor::new();
            let mut seq = vec![first; 20];
            seq.resize(30, second);
            assert_eq!(
                collect_moves(&mut clock, &mut cursor, seq),
                vec![
                    (0, false, after_first),
                    (20, true, after_flip_1),
                    (28, true, after_flip_2),
                ]
            );

            // Reversal at k = 21 (during 8-tick interval) finishes countdown and steps at t = 28.
            let mut clock = PadClock::new();
            let mut cursor = FourChoiceCursor::new();
            let mut seq = vec![first; 21];
            seq.resize(30, second);
            assert_eq!(
                collect_moves(&mut clock, &mut cursor, seq),
                vec![
                    (0, false, after_first),
                    (20, true, 2),
                    (28, true, after_first),
                ]
            );
        }
    }

    #[test]
    fn stall_freezes_shared_timer_and_ignores_release_during_stall() {
        let mut clock = PadClock::new();
        let mut cursor = FourChoiceCursor::new();

        assert_eq!(
            cursor.step(clock.poll(Pad::DOWN)).unwrap(),
            CursorEvent::Moved {
                index: 1,
                repeated: false
            }
        );
        for _ in 0..10 {
            assert_eq!(
                cursor.step(clock.poll(Pad::DOWN)).unwrap(),
                CursorEvent::Unchanged
            );
        }
        assert_eq!(cursor.repeat_timer(), 10);

        for _ in 0..4 {
            assert_eq!(
                cursor
                    .step(clock.step(Pad::EMPTY, ClockStep::Stall))
                    .unwrap(),
                CursorEvent::Stalled
            );
        }
        assert_eq!(cursor.repeat_timer(), 10);

        for _ in 0..9 {
            assert_eq!(
                cursor.step(clock.poll(Pad::DOWN)).unwrap(),
                CursorEvent::Unchanged
            );
        }
        let repeat = clock.poll(Pad::DOWN);
        assert_eq!((repeat.polled_ticks, repeat.host_frame), (21, 25));
        assert_eq!(
            cursor.step(repeat).unwrap(),
            CursorEvent::Moved {
                index: 2,
                repeated: true
            }
        );
        assert_eq!(cursor.repeat_timer(), REPEAT_INTERVAL_TICKS);
    }

    #[test]
    fn neutral_and_non_vertical_buttons_clear_timer_while_overlays_preserve_it() {
        // Non-vertical solo buttons (including Left) are no-ops and reset the shared timer.
        for interrupt in [
            Pad::EMPTY,
            Pad::LEFT,
            Pad::RIGHT,
            Pad::B,
            Pad::START,
            Pad::SELECT,
        ] {
            let mut clock = PadClock::new();
            let mut cursor = FourChoiceCursor::new();
            cursor.step(clock.poll(Pad::DOWN)).unwrap();
            for _ in 0..10 {
                cursor.step(clock.poll(Pad::DOWN)).unwrap();
            }
            assert_eq!(
                cursor.step(clock.poll(interrupt)).unwrap(),
                CursorEvent::Unchanged
            );
            assert_eq!(cursor.repeat_timer(), 0);
            assert_eq!(
                cursor.step(clock.poll(Pad::UP)).unwrap(),
                CursorEvent::Moved {
                    index: 0,
                    repeated: false
                }
            );
            assert_eq!(cursor.repeat_timer(), REPEAT_INITIAL_TICKS);
        }

        // Allowed diagonals and non-A chords do not disturb countdown or repeat timing.
        let mut clock = PadClock::new();
        let mut cursor = FourChoiceCursor::new();
        let overlays = [
            Pad::DOWN | Pad::LEFT,
            Pad::DOWN | Pad::RIGHT,
            Pad::DOWN | Pad::B,
            Pad::DOWN | Pad::START,
            Pad::DOWN | Pad::SELECT,
            Pad::DOWN | Pad::LEFT | Pad::B,
        ];
        let mut seq = Vec::with_capacity(29);
        for tick in 0..29 {
            seq.push(overlays[tick % overlays.len()]);
        }
        assert_eq!(
            collect_moves(&mut clock, &mut cursor, seq),
            vec![(0, false, 1), (20, true, 2), (28, true, 3)]
        );
    }

    #[test]
    fn edge_a_exits_after_navigation_hides_oam_and_blocks_post_exit_steps() {
        // Pre-held A never exits (solo or combined with navigation).
        let mut clock = PadClock::new();
        clock.poll(Pad::A);
        let mut cursor = FourChoiceCursor::at(2).unwrap();
        assert_eq!(
            cursor.step(clock.poll(Pad::A)).unwrap(),
            CursorEvent::Unchanged
        );
        assert_eq!(
            cursor.step(clock.poll(Pad::A | Pad::DOWN)).unwrap(),
            CursorEvent::Moved {
                index: 3,
                repeated: false
            }
        );
        assert!(!cursor.is_exited());
        assert_eq!(cursor.sprite_y(), 0x80);

        // Solo A and A + non-vertical exit with current index and hide OAM.
        for chord in [
            Pad::A,
            Pad::A | Pad::LEFT,
            Pad::A | Pad::RIGHT,
            Pad::A | Pad::B,
            Pad::A | Pad::START,
            Pad::A | Pad::SELECT,
        ] {
            let mut clock = PadClock::new();
            let mut cursor = FourChoiceCursor::at(2).unwrap();
            assert_eq!(
                cursor.step(clock.poll(chord)).unwrap(),
                CursorEvent::Exited { selected: 2 }
            );
            assert_eq!(cursor.selected(), Some(2));
            assert_eq!(cursor.sprite_y(), CURSOR_SPRITE_Y_HIDDEN);
            assert_eq!(cursor.repeat_timer(), 0);
            assert!(cursor.is_exited());
        }

        // A|Down and A|Up step FIRST, then exit with post-step index and timer = 20.
        for (dir, expected) in [(Pad::DOWN, 1u8), (Pad::UP, 3u8)] {
            let mut clock = PadClock::new();
            let mut cursor = FourChoiceCursor::new();
            assert_eq!(
                cursor.step(clock.poll(Pad::A | dir)).unwrap(),
                CursorEvent::Exited { selected: expected }
            );
            assert_eq!(cursor.index(), expected);
            assert_eq!(cursor.selected(), Some(expected));
            assert_eq!(cursor.repeat_timer(), REPEAT_INITIAL_TICKS);
            assert_eq!(cursor.sprite_y(), CURSOR_SPRITE_Y_HIDDEN);
        }

        // Down hold + rising-edge A on exact +20 repeat tick repeats FIRST (1->2) then exits.
        let mut clock = PadClock::new();
        let mut cursor = FourChoiceCursor::new();
        for _ in 0..20 {
            cursor.step(clock.poll(Pad::DOWN)).unwrap();
        }
        assert_eq!(cursor.index(), 1);
        assert_eq!(cursor.repeat_timer(), 1);
        assert_eq!(
            cursor.step(clock.poll(Pad::DOWN | Pad::A)).unwrap(),
            CursorEvent::Exited { selected: 2 }
        );
        assert_eq!(cursor.repeat_timer(), REPEAT_INTERVAL_TICKS);
        assert_eq!(cursor.sprite_y(), CURSOR_SPRITE_Y_HIDDEN);

        // Any step after exit (poll or stall) errors without mutating state; reset re-enables.
        assert_eq!(
            cursor.step(clock.poll(Pad::EMPTY)).unwrap_err(),
            CursorError::AlreadyExited
        );
        assert_eq!(
            cursor.step(clock.stall()).unwrap_err(),
            CursorError::AlreadyExited
        );
        assert_eq!(
            (cursor.index(), cursor.selected(), cursor.sprite_y()),
            (2, Some(2), CURSOR_SPRITE_Y_HIDDEN)
        );

        cursor.reset();
        assert_eq!(
            (
                cursor.index(),
                cursor.selected(),
                cursor.repeat_timer(),
                cursor.sprite_y()
            ),
            (0, None, 0, 0x50)
        );
        assert_eq!(
            cursor.step(clock.poll(Pad::DOWN)).unwrap(),
            CursorEvent::Moved {
                index: 1,
                repeated: false
            }
        );
    }

    #[test]
    fn impossible_dpad_and_invalid_samples_error_without_mutation() {
        let mut clock = PadClock::new();
        let mut cursor = FourChoiceCursor::at(1).unwrap();
        cursor.step(clock.poll(Pad::DOWN)).unwrap();
        let before = cursor;

        for bad in [
            Pad::UP | Pad::DOWN,
            Pad::LEFT | Pad::RIGHT,
            Pad::UP | Pad::DOWN | Pad::LEFT,
            Pad::UP | Pad::LEFT | Pad::RIGHT,
            Pad::UP | Pad::DOWN | Pad::LEFT | Pad::RIGHT,
            Pad::UP | Pad::DOWN | Pad::A,
        ] {
            assert_eq!(
                cursor.step(clock.poll(bad)).unwrap_err(),
                CursorError::ImpossibleDpad(bad)
            );
            assert_eq!(cursor, before);
        }

        let invalid = PadSample {
            host_frame: 11,
            polled_ticks: 11,
            nmi_clock: 11,
            step: ClockStep::Poll,
            held: Pad::EMPTY,
            pressed: Pad::UP,
        };
        assert_eq!(
            cursor.step(invalid).unwrap_err(),
            CursorError::InvalidSample {
                held: Pad::EMPTY,
                pressed: Pad::UP,
            }
        );
        assert_eq!(cursor, before);
    }
}
