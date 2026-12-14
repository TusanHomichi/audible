//! Explicitly clocked Player 1 controller sampler and 8-bit NMI tick counter.

use crate::pad::Pad;

/// Whether a host frame executed the polled NMI input tick or stalled.
///
/// [`crate::StartMachine`] chooses this for the startup sequence. Callers driving
/// a [`PadClock`] directly can supply their own schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClockStep {
    /// Unpolled host frame (boot or load stall): the 8-bit NMI clock, held
    /// state, and rising-edge pressed state remain frozen, and any raw input on
    /// this host frame is unobserved.
    Stall,
    /// Polled NMI tick: the 8-bit NMI clock increments modulo 256, held state
    /// updates to the sampled pad, and pressed state records pure rising edges
    /// relative to the previous polled held state.
    Poll,
}

/// Snapshot produced by advancing [`PadClock`] by one host frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PadSample {
    /// 1-based host frame count after this step (`t + 1` for 0-based step `t`).
    pub host_frame: u64,
    /// Monotonic count of polled NMI ticks observed so far.
    pub polled_ticks: u64,
    /// Retail 8-bit polled NMI clock (wraps `255 -> 0`; frozen on stalls).
    pub nmi_clock: u8,
    /// Whether this host frame polled or stalled.
    pub step: ClockStep,
    /// Player 1 held buttons after this host frame (frozen on stalls).
    pub held: Pad,
    /// Player 1 newly pressed rising-edge buttons after this host frame
    /// (frozen on stalls).
    pub pressed: Pad,
}

/// Explicitly clocked Player 1 controller state and 8-bit NMI clock.
///
/// Matches the black-box clock-gated retail invariant:
/// - `host_frame` advances by `+1` on every host frame (`Poll` or `Stall`).
/// - On [`ClockStep::Poll`]: `nmi_clock` wraps `+1 mod 256`, `held` samples
///   `raw_input`, and `pressed` becomes `raw_input & !last_polled_held`.
/// - On [`ClockStep::Stall`]: `nmi_clock`, `held`, and `pressed` freeze at
///   their previous values; inputs and releases occurring solely during stalls
///   are unobserved.
///
/// Only the first controller is modeled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct PadClock {
    host_frame: u64,
    polled_ticks: u64,
    held: Pad,
    pressed: Pad,
}

impl PadClock {
    /// Creates a fresh power-on clock with all counters and buttons at zero.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            host_frame: 0,
            polled_ticks: 0,
            held: Pad::EMPTY,
            pressed: Pad::EMPTY,
        }
    }

    /// Returns the total host frames advanced (`0` before the first step).
    #[must_use]
    pub const fn host_frame(&self) -> u64 {
        self.host_frame
    }

    /// Returns the total polled NMI ticks executed (`0` before the first poll).
    #[must_use]
    pub const fn polled_ticks(&self) -> u64 {
        self.polled_ticks
    }

    /// Returns the retail 8-bit polled NMI clock (`u8`, wrapping modulo 256).
    #[must_use]
    pub const fn nmi_clock(&self) -> u8 {
        self.polled_ticks as u8
    }

    /// Returns Player 1's current held buttons (also the previous polled sample).
    #[must_use]
    pub const fn held(&self) -> Pad {
        self.held
    }

    /// Returns Player 1's pure rising-edge pressed buttons (frozen on stalls).
    #[must_use]
    pub const fn pressed(&self) -> Pad {
        self.pressed
    }

    /// Advances by one host frame under the caller-supplied [`ClockStep`].
    ///
    /// On [`ClockStep::Stall`], `raw_input` is ignored and all polled registers
    /// (`nmi_clock`, `held`, `pressed`) stay frozen.
    pub fn step(&mut self, raw_input: Pad, step: ClockStep) -> PadSample {
        self.host_frame = self.host_frame.wrapping_add(1);
        match step {
            ClockStep::Stall => {}
            ClockStep::Poll => {
                self.polled_ticks = self.polled_ticks.wrapping_add(1);
                let prev_held = self.held;
                self.held = raw_input;
                self.pressed = raw_input.rising_edge_from(prev_held);
            }
        }

        PadSample {
            host_frame: self.host_frame,
            polled_ticks: self.polled_ticks,
            nmi_clock: self.nmi_clock(),
            step,
            held: self.held,
            pressed: self.pressed,
        }
    }

    /// Convenience wrapper for `self.step(raw_input, ClockStep::Poll)`.
    pub fn poll(&mut self, raw_input: Pad) -> PadSample {
        self.step(raw_input, ClockStep::Poll)
    }

    /// Convenience wrapper for `self.step(Pad::EMPTY, ClockStep::Stall)`.
    pub fn stall(&mut self) -> PadSample {
        self.step(Pad::EMPTY, ClockStep::Stall)
    }
}

#[cfg(test)]
mod tests {
    use super::{ClockStep, PadClock};
    use crate::pad::Pad;

    #[test]
    fn host_frames_and_polled_ticks_wrap_independently() {
        let mut clock = PadClock {
            host_frame: u64::MAX,
            polled_ticks: u64::MAX,
            ..PadClock::new()
        };
        let pause = clock.stall();
        assert_eq!(
            (pause.host_frame, pause.polled_ticks, pause.nmi_clock),
            (0, u64::MAX, 255)
        );
        let next = clock.poll(Pad::A);
        assert_eq!(
            (next.host_frame, next.polled_ticks, next.nmi_clock),
            (1, 0, 0)
        );
        assert_eq!(next.pressed, Pad::A);
    }

    #[test]
    fn leading_stalls_keep_nmi_clock_zero_and_ignore_input() {
        let mut clock = PadClock::new();
        for _ in 0..3 {
            let s = clock.step(Pad::RIGHT, ClockStep::Stall);
            assert_eq!(s.nmi_clock, 0);
            assert_eq!(s.polled_ticks, 0);
            assert_eq!(s.held, Pad::EMPTY);
            assert_eq!(s.pressed, Pad::EMPTY);
        }
        assert_eq!(clock.host_frame(), 3);

        let first_poll = clock.poll(Pad::EMPTY);
        assert_eq!(first_poll.host_frame, 4);
        assert_eq!(first_poll.polled_ticks, 1);
        assert_eq!(first_poll.nmi_clock, 1);
        assert_eq!(first_poll.held, Pad::EMPTY);
        assert_eq!(first_poll.pressed, Pad::EMPTY);
    }

    #[test]
    fn nmi_clock_wraps_modulo_256_independently_of_host_frame() {
        let mut clock = PadClock::new();
        clock.stall();
        clock.stall();
        for expected in 1..=255u8 {
            let s = clock.poll(Pad::EMPTY);
            assert_eq!(s.nmi_clock, expected);
            assert_eq!(s.polled_ticks, u64::from(expected));
            assert_eq!(s.host_frame, u64::from(expected) + 2);
        }

        // Stall at 255 freezes the clock before wrapping.
        let stalled = clock.step(Pad::A, ClockStep::Stall);
        assert_eq!(stalled.nmi_clock, 255);
        assert_eq!(stalled.polled_ticks, 255);
        assert_eq!(stalled.host_frame, 258);
        assert_eq!(stalled.held, Pad::EMPTY);

        // Next poll wraps 255 -> 0 while host_frame and polled_ticks keep climbing.
        let wrapped = clock.poll(Pad::EMPTY);
        assert_eq!(wrapped.nmi_clock, 0);
        assert_eq!(wrapped.polled_ticks, 256);
        assert_eq!(wrapped.host_frame, 259);

        let after_wrap = clock.poll(Pad::EMPTY);
        assert_eq!(after_wrap.nmi_clock, 1);
        assert_eq!(after_wrap.polled_ticks, 257);
        assert_eq!(after_wrap.host_frame, 260);
    }

    #[test]
    fn stall_freezes_pressed_and_misses_release_across_stall() {
        let mut clock = PadClock::new();
        let press = clock.poll(Pad::START);
        assert_eq!(press.nmi_clock, 1);
        assert_eq!(press.held, Pad::START);
        assert_eq!(press.pressed, Pad::START);

        // Release occurring solely across consecutive stalls is unobserved,
        // and pressed remains frozen at its last polled value.
        for expected_frame in 2..=6 {
            let s = clock.step(Pad::EMPTY, ClockStep::Stall);
            assert_eq!(s.host_frame, expected_frame);
            assert_eq!(s.nmi_clock, 1);
            assert_eq!(s.held, Pad::START);
            assert_eq!(s.pressed, Pad::START);
        }

        // Re-pressing Start on the next polled tick yields no rising edge.
        let repressed = clock.poll(Pad::START);
        assert_eq!(repressed.nmi_clock, 2);
        assert_eq!(repressed.held, Pad::START);
        assert_eq!(repressed.pressed, Pad::EMPTY);
    }

    #[test]
    fn sustained_hold_keeps_pressed_empty_after_first_poll() {
        let mut clock = PadClock::new();
        let first = clock.poll(Pad::DOWN);
        assert_eq!(first.held, Pad::DOWN);
        assert_eq!(first.pressed, Pad::DOWN);

        for _ in 0..50 {
            let s = clock.poll(Pad::DOWN);
            assert_eq!(s.held, Pad::DOWN);
            assert_eq!(s.pressed, Pad::EMPTY);
        }
    }

    #[test]
    fn chord_transitions_compute_bitwise_rising_edges() {
        let mut clock = PadClock::new();
        let seq = [
            (Pad::UP, Pad::UP),
            (Pad::UP, Pad::EMPTY),
            (Pad::EMPTY, Pad::EMPTY),
            (Pad::UP, Pad::UP),
            (Pad::UP | Pad::LEFT, Pad::LEFT),
            (Pad::LEFT, Pad::EMPTY),
            (Pad::DOWN | Pad::RIGHT, Pad::DOWN | Pad::RIGHT),
            (Pad::DOWN | Pad::RIGHT, Pad::EMPTY),
        ];

        for (raw, expected_pressed) in seq {
            let s = clock.poll(raw);
            assert_eq!(s.held, raw);
            assert_eq!(s.pressed, expected_pressed);
        }
    }
}
