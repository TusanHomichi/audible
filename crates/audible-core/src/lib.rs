//! Controller sampling, save-RAM startup classification, and menu navigation
//! for Audible.
//!
//! [`StartMachine`] takes either an explicit [`StartupCondition`] via
//! [`StartMachine::new`] or an optional 8,192-byte save image classified by
//! [`SaveClassifier`] via [`StartMachine::from_save`], then one [`Pad`] per
//! host frame through the first menu selection. For a custom polling schedule,
//! use [`PadClock`] and [`FourChoiceCursor`] directly.
//!
//! ```
//! use audible_core::{
//!     CursorEvent, Pad, StartEvent, StartMachine, StartStage, StartupCondition,
//! };
//!
//! let mut machine = StartMachine::new(StartupCondition::InitialOrBadHeader);
//! while machine.stage() != StartStage::Intro {
//!     machine.step(Pad::EMPTY)?;
//! }
//! // Intro skip is accepted from stage offset +6 onward.
//! for _ in 0..5 {
//!     machine.step(Pad::EMPTY)?;
//! }
//! assert_eq!(machine.step(Pad::START)?.event, StartEvent::IntroSkipped);
//! while machine.stage() != StartStage::Title {
//!     machine.step(Pad::EMPTY)?;
//! }
//! // Title confirm is accepted after 8 lockout polls.
//! for _ in 0..8 {
//!     machine.step(Pad::EMPTY)?;
//! }
//! assert_eq!(machine.step(Pad::START)?.event, StartEvent::TitleConfirmed);
//! while machine.stage() != StartStage::Menu {
//!     machine.step(Pad::EMPTY)?;
//! }
//! let exit = machine.step(Pad::A | Pad::DOWN)?;
//! assert_eq!(exit.event, StartEvent::Menu(CursorEvent::Exited { selected: 1 }));
//! # Ok::<(), audible_core::StartError>(())
//! ```

pub mod audio;
pub mod clock;
pub mod field;
pub mod game;
pub mod league;
pub mod menu;
pub mod pad;
pub mod ppu;
pub mod ppu2c02;
pub mod retail;
mod retail_render;
pub mod rules;
pub mod save;
pub mod start;

pub use audio::{APU_REG_END, APU_REG_START, ApuWrite, AudioEvent, MusicTrack, SfxCue};
pub use clock::{ClockStep, PadClock, PadSample};
pub use field::{ControlMode, MatchPhase, MatchState, TeamSide, TeamStats};
pub use game::{GameScreen, GameSession, Standing};
pub use league::{
    AllStarSlot, FormationSet, KitPalette, LEAGUE_TEAMS, LeagueData, OffenseStyle, POSITION_LABELS,
    PlayMenuEntry, PlayerData, ROSTER_SLOTS, ScheduleGame, TeamData, TeamUniform,
};
pub use menu::{
    CHOICE_COUNT, CURSOR_SPRITE_Y_BASE, CURSOR_SPRITE_Y_HIDDEN, CURSOR_SPRITE_Y_STEP, CursorError,
    CursorEvent, FourChoiceCursor, REPEAT_INITIAL_TICKS, REPEAT_INTERVAL_TICKS,
};
pub use pad::Pad;
pub use ppu::{
    FrameBuffer, NES_HEIGHT, NES_PALETTE, NES_PIXEL_COUNT, NES_RGB_LEN, NES_WIDTH, nes_color,
};
pub use ppu2c02::{CHR_1K_BYTES, Ppu2C02, ScanlineBand};
pub use retail::{
    RetailBlock4x4, RetailHelmet, RetailNsfTracks, RetailPalettes, RetailPresentation,
};
pub use rules::{CpuPlayChoice, MatchEvent, MatchRules, ScoreKind, VanillaRules};
pub use save::{
    SAVE_CHECKSUM_RANGE, SAVE_HEADER_LEN, SAVE_HEADER_RANGE, SAVE_PROTECTED_SPANS, SAVE_RAM_LEN,
    SaveClassifier, SaveError,
};
pub use start::{
    BOOT_POLLS_CORRUPTED_PAYLOAD, BOOT_POLLS_INITIAL_OR_BAD_HEADER, BOOT_POLLS_VALID_EXISTING,
    INTRO_DEMO_ENTRY_OFFSET, INTRO_NATURAL_STALL_OFFSETS, INTRO_SKIP_ACCEPT_OFFSET,
    INTRO_SKIP_TRANSITION_FRAMES, POWER_ON_STALL_FRAMES, StartError, StartEvent, StartMachine,
    StartStage, StartStep, StartupCondition, TITLE_LOCKOUT_TICKS, TITLE_TO_MENU_FRAMES,
    TITLE_TO_MENU_STALL_OFFSETS,
};

#[cfg(test)]
mod tests {
    use crate::{
        CURSOR_SPRITE_Y_HIDDEN, ClockStep, CursorError, CursorEvent, FourChoiceCursor, Pad,
        PadClock, PadSample,
    };

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct TraceRow {
        sample: PadSample,
        cursor_index: Option<u8>,
        sprite_y: Option<u8>,
        cursor_event: Option<CursorEvent>,
    }

    fn run_schedule(schedule: &[(Pad, ClockStep, bool)]) -> Vec<TraceRow> {
        let mut clock = PadClock::new();
        let mut cursor = FourChoiceCursor::new();
        let mut was_in_menu = false;
        let mut out = Vec::with_capacity(schedule.len());

        for &(pad, step, in_menu) in schedule {
            let sample = clock.step(pad, step);
            let (cursor_index, sprite_y, cursor_event) = if in_menu {
                if !was_in_menu {
                    cursor.reset();
                }
                let ev = cursor.step(sample).expect("synthetic schedule valid");
                (Some(cursor.index()), Some(cursor.sprite_y()), Some(ev))
            } else {
                (None, None, None)
            };
            was_in_menu = in_menu;
            out.push(TraceRow {
                sample,
                cursor_index,
                sprite_y,
                cursor_event,
            });
        }
        out
    }

    fn first_diff(
        a: &[TraceRow],
        b: &[TraceRow],
        pred: impl Fn(&TraceRow, &TraceRow) -> bool,
    ) -> Option<usize> {
        a.iter().zip(b).position(|(x, y)| pred(x, y))
    }

    fn diff_summary(
        base: &[TraceRow],
        mutated: &[TraceRow],
    ) -> (Option<usize>, Option<usize>, Option<usize>, Option<usize>) {
        (
            first_diff(base, mutated, |a, b| {
                a.sample.nmi_clock != b.sample.nmi_clock
            }),
            first_diff(base, mutated, |a, b| a.sample.held != b.sample.held),
            first_diff(base, mutated, |a, b| a.sample.pressed != b.sample.pressed),
            first_diff(base, mutated, |a, b| a.cursor_index != b.cursor_index),
        )
    }

    /// Synthetic 40-frame schedule covering leading/mid stalls, pre-menu chords,
    /// menu wrap, hold/release, and an inactive-after-exit tail.
    fn synthetic_baseline() -> Vec<(Pad, ClockStep, bool)> {
        let mut s = vec![(Pad::EMPTY, ClockStep::Poll, false); 40];
        for idx in [0, 1, 2, 6, 15, 16, 21] {
            s[idx].1 = ClockStep::Stall;
        }
        s[8].0 = Pad::UP;
        s[9].0 = Pad::UP;
        s[11].0 = Pad::UP;
        s[12].0 = Pad::UP | Pad::LEFT;
        s[13].0 = Pad::LEFT;
        s[14].0 = Pad::DOWN | Pad::RIGHT;

        for row in &mut s[22..38] {
            row.2 = true;
        }
        // Down x4 (0->1->2->3->0), Up hold (0->3) + release + Up tap (3->2), then A|Down exit (2->3).
        for idx in [23, 25, 27, 29] {
            s[idx].0 = Pad::DOWN;
        }
        for idx in [31, 32, 33, 35] {
            s[idx].0 = Pad::UP;
        }
        s[37].0 = Pad::A | Pad::DOWN;
        s
    }

    #[test]
    fn clock_and_cursor_mutations_match_first_diff_and_exit_contract() {
        let base_sched = synthetic_baseline();
        let base = run_schedule(&base_sched);
        assert_eq!(base[36].cursor_index, Some(2));
        assert_eq!(
            base[37].cursor_event,
            Some(CursorEvent::Exited { selected: 3 })
        );
        assert_eq!(base[37].sprite_y, Some(CURSOR_SPRITE_Y_HIDDEN));

        // Leading and mid-run stall injections are completely unobserved.
        for stall_idx in [2usize, 6] {
            let mut m = base_sched.clone();
            m[stall_idx].0 = Pad::RIGHT;
            assert_eq!(run_schedule(&m), base);
        }

        // Drop pre-menu release (10): held@10, pressed@11; clock & cursor unaffected.
        let mut m = base_sched.clone();
        m[10].0 = Pad::UP;
        assert_eq!(
            diff_summary(&base, &run_schedule(&m)),
            (None, Some(10), Some(11), None)
        );

        // Drop menu Down release (24): held@24, pressed&cursor@25.
        let mut m = base_sched.clone();
        m[24].0 = Pad::DOWN;
        let t = run_schedule(&m);
        assert_eq!(
            diff_summary(&base, &t),
            (None, Some(24), Some(25), Some(25))
        );
        assert_eq!(
            t[37].cursor_event,
            Some(CursorEvent::Exited { selected: 2 })
        );

        // Replace Down@23 with Left (no-op): held, pressed, cursor all differ@23.
        let mut m = base_sched.clone();
        m[23].0 = Pad::LEFT;
        let t = run_schedule(&m);
        assert_eq!(
            diff_summary(&base, &t),
            (None, Some(23), Some(23), Some(23))
        );
        assert_eq!(
            t[37].cursor_event,
            Some(CursorEvent::Exited { selected: 2 })
        );

        // Pre-held Down across menu entry (20..=22): steps immediately at 22 despite pressed == EMPTY.
        let mut m = base_sched.clone();
        m[20].0 = Pad::DOWN;
        m[22].0 = Pad::DOWN;
        let t = run_schedule(&m);
        assert_eq!(t[22].sample.pressed, Pad::EMPTY);
        assert_eq!(
            t[22].cursor_event,
            Some(CursorEvent::Moved {
                index: 1,
                repeated: false
            })
        );

        // Caller never enters menu: cursor stays inactive while PadClock trace is identical.
        let mut m = base_sched;
        for row in &mut m[22..] {
            row.2 = false;
        }
        let t = run_schedule(&m);
        assert!(t.iter().all(|r| r.cursor_index.is_none()));
        assert_eq!(first_diff(&base, &t, |a, b| a.sample != b.sample), None);

        // Stepping once more after exit returns AlreadyExited.
        let mut clock = PadClock::new();
        let mut cursor = FourChoiceCursor::new();
        assert_eq!(
            cursor.step(clock.poll(Pad::A)).unwrap(),
            CursorEvent::Exited { selected: 0 }
        );
        assert_eq!(
            cursor.step(clock.poll(Pad::EMPTY)).unwrap_err(),
            CursorError::AlreadyExited
        );
    }
}
