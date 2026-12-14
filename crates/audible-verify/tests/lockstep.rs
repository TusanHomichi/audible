//! Zero-ROM independent synthetic verification tests for `audible-verify`.

use audible_core::{
    CURSOR_SPRITE_Y_HIDDEN, Pad, SAVE_CHECKSUM_RANGE, SAVE_HEADER_LEN, SAVE_HEADER_RANGE,
    SAVE_RAM_LEN, SaveClassifier, StartError, StartStage, StartupCondition,
};
use audible_verify::{
    Candidate, CursorObservation, CursorSpan, Mismatch, Observation, ObserveError, StartCandidate,
    WORK_RAM_CURSOR_INDEX, WORK_RAM_CURSOR_REPEAT_TIMER, WORK_RAM_CURSOR_SPRITE_Y, WORK_RAM_HELD,
    WORK_RAM_MIN_LEN, WORK_RAM_NMI_CLOCK, WORK_RAM_PRESSED, verify, verify_candidate,
};
use kit_oracle::backend::{EmulatorBackend, Identity, WorkRam};
use kit_oracle::lockstep::{Fault, Position, RunError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefPhase {
    PowerOn(u8),
    Boot(u8),
    Intro(u16),
    IntroToTitle(u8),
    Title(u8),
    TitleToMenu(u8),
    Menu,
    Exited,
}

#[derive(Debug, Clone)]
enum FaultInjection {
    None,
    /// Skip the stall at a 1-based candidate-relative frame (causes clock drift).
    SkipStallAt(u64),
    /// Force an extra stall at a 1-based candidate-relative frame (causes clock drift).
    ExtraStallAt(u64),
    /// Drop a polled input (treat as EMPTY) at a 1-based frame (missed pulse).
    DropInputAt(u64),
    /// Replace held input with a wrong pad at a 1-based frame (wrong input).
    ReplaceInputAt(u64, Pad),
    /// Poll input during a stall without advancing the clock (tests dropped-pulse check).
    LatchOnStallAt(u64),
    /// Overwrite a single work RAM byte after stepping a 1-based frame.
    MutateRamAt {
        frame: u64,
        offset: usize,
        value: u8,
    },
    /// Fail `advance` at a 1-based frame.
    AdvanceErrorAt(u64),
    /// Fail `work_ram` at a 1-based frame.
    RamErrorAt(u64),
    /// Return a truncated work RAM buffer at a 1-based frame.
    TruncateRamAt {
        frame: u64,
        len: usize,
    },
    /// Advance `host_frame` by an invalid delta at a 1-based frame.
    BadHostStepAt {
        frame: u64,
        delta: u64,
    },
}

/// Independent synthetic NES work-RAM model (no `StartMachine` reuse).
struct SyntheticNes {
    boundary: &'static str,
    host_frame: u64,
    steps: u64,
    boot_polls: u8,
    phase: RefPhase,
    nmi_clock: u8,
    held: Pad,
    pressed: Pad,
    cursor_index: u8,
    repeat_timer: u8,
    ram: [u8; 0x0800],
    post_exit_ram_index: u8,
    post_exit_ram_timer: u8,
    fault: FaultInjection,
}

impl SyntheticNes {
    fn new(boot_polls: u8) -> Self {
        let mut ram = [0u8; 0x0800];
        // Pre-menu garbage at cursor offsets proves they are ignored before menu entry.
        ram[WORK_RAM_CURSOR_INDEX] = 0xAA;
        ram[WORK_RAM_CURSOR_REPEAT_TIMER] = 0xBB;
        ram[WORK_RAM_CURSOR_SPRITE_Y] = 0xCC;
        Self {
            boundary: "nmi-end",
            host_frame: 0,
            steps: 0,
            boot_polls,
            phase: RefPhase::PowerOn(0),
            nmi_clock: 0,
            held: Pad::EMPTY,
            pressed: Pad::EMPTY,
            cursor_index: 0,
            repeat_timer: 0,
            ram,
            post_exit_ram_index: 0x99,
            post_exit_ram_timer: 0x77,
            fault: FaultInjection::None,
        }
    }

    fn with_anchor(mut self, host_frame: u64) -> Self {
        self.host_frame = host_frame;
        self
    }

    fn with_fault(mut self, fault: FaultInjection) -> Self {
        self.fault = fault;
        self
    }

    fn is_natural_stall(&self) -> bool {
        match self.phase {
            RefPhase::PowerOn(_) => true,
            RefPhase::Boot(done) => done == self.boot_polls,
            RefPhase::Intro(off) => matches!(off, 514 | 848 | 850 | 1605 | 1750 | 1751),
            RefPhase::IntroToTitle(off) => off > 1,
            RefPhase::TitleToMenu(off) => matches!(off, 122 | 124),
            RefPhase::Title(_) | RefPhase::Menu | RefPhase::Exited => false,
        }
    }

    fn sync_clock_ram(&mut self) {
        self.ram[WORK_RAM_NMI_CLOCK] = self.nmi_clock;
        self.ram[WORK_RAM_HELD] = self.held.to_serial_bits();
        self.ram[WORK_RAM_PRESSED] = self.pressed.to_serial_bits();
    }
}

impl EmulatorBackend for SyntheticNes {
    type Input = Pad;
    type Error = &'static str;

    fn identity(&self) -> Identity<'_> {
        Identity {
            producer: "synthetic-nes",
            boundary: self.boundary,
        }
    }

    fn host_frame(&self) -> u64 {
        self.host_frame
    }

    fn advance(&mut self, input: &Pad) -> Result<(), Self::Error> {
        let next_step = self.steps + 1;
        if matches!(self.fault, FaultInjection::AdvanceErrorAt(f) if f == next_step) {
            return Err("synthetic advance fault");
        }
        self.steps = next_step;
        let host_delta = match self.fault {
            FaultInjection::BadHostStepAt { frame, delta } if frame == next_step => delta,
            _ => 1,
        };
        self.host_frame = self.host_frame.wrapping_add(host_delta);

        let effective_input = match self.fault {
            FaultInjection::DropInputAt(f) if f == next_step => Pad::EMPTY,
            FaultInjection::ReplaceInputAt(f, pad) if f == next_step => pad,
            _ => *input,
        };

        let mut stalled = self.is_natural_stall();
        if matches!(self.fault, FaultInjection::SkipStallAt(f) if f == next_step) {
            stalled = false;
        }
        if matches!(self.fault, FaultInjection::ExtraStallAt(f) if f == next_step) {
            stalled = true;
        }

        if !stalled {
            self.nmi_clock = self.nmi_clock.wrapping_add(1);
            let prev = self.held;
            self.held = effective_input;
            self.pressed = effective_input.rising_edge_from(prev);
        } else if matches!(self.fault, FaultInjection::LatchOnStallAt(f) if f == next_step) {
            let prev = self.held;
            self.held = effective_input;
            self.pressed = effective_input.rising_edge_from(prev);
        }
        self.sync_clock_ram();

        match self.phase {
            RefPhase::PowerOn(done) => {
                self.phase = if done + 1 == 5 {
                    RefPhase::Boot(0)
                } else {
                    RefPhase::PowerOn(done + 1)
                };
            }
            RefPhase::Boot(done) => {
                if done == self.boot_polls {
                    self.phase = RefPhase::Intro(1);
                } else {
                    self.phase = RefPhase::Boot(done + 1);
                }
            }
            RefPhase::Intro(off) => {
                let skip_buttons = Pad::A | Pad::B | Pad::SELECT | Pad::START;
                if off >= 6 && !stalled && self.pressed.intersects(skip_buttons) {
                    self.phase = RefPhase::IntroToTitle(1);
                } else {
                    self.phase = RefPhase::Intro(off + 1);
                }
            }
            RefPhase::IntroToTitle(off) => {
                self.phase = if off == 3 {
                    RefPhase::Title(8)
                } else {
                    RefPhase::IntroToTitle(off + 1)
                };
            }
            RefPhase::Title(lockout) => {
                if lockout == 0 {
                    if self.pressed.intersects(Pad::A | Pad::START) {
                        self.phase = RefPhase::TitleToMenu(1);
                    }
                } else {
                    self.phase = RefPhase::Title(lockout - 1);
                }
            }
            RefPhase::TitleToMenu(off) => {
                if off == 131 {
                    self.phase = RefPhase::Menu;
                    self.cursor_index = 0;
                    self.repeat_timer = 0;
                    self.ram[WORK_RAM_CURSOR_INDEX] = 0;
                    self.ram[WORK_RAM_CURSOR_REPEAT_TIMER] = 0;
                    self.ram[WORK_RAM_CURSOR_SPRITE_Y] = 0x50;
                } else {
                    self.phase = RefPhase::TitleToMenu(off + 1);
                }
            }
            RefPhase::Menu => {
                if !stalled {
                    let delta = if self.held.contains(Pad::DOWN) {
                        Some(1u8)
                    } else if self.held.contains(Pad::UP) {
                        Some(3u8)
                    } else {
                        self.repeat_timer = 0;
                        None
                    };
                    if let Some(d) = delta {
                        if self.repeat_timer == 0 {
                            self.cursor_index = (self.cursor_index + d) % 4;
                            self.repeat_timer = 20;
                        } else {
                            self.repeat_timer -= 1;
                            if self.repeat_timer == 0 {
                                self.cursor_index = (self.cursor_index + d) % 4;
                                self.repeat_timer = 8;
                            }
                        }
                    }
                    if self.pressed.contains(Pad::A) {
                        self.phase = RefPhase::Exited;
                        self.ram[WORK_RAM_CURSOR_SPRITE_Y] = CURSOR_SPRITE_Y_HIDDEN;
                        // Post-exit RAM index/timer can be overwritten by destination screen.
                        self.ram[WORK_RAM_CURSOR_INDEX] = self.post_exit_ram_index;
                        self.ram[WORK_RAM_CURSOR_REPEAT_TIMER] = self.post_exit_ram_timer;
                    } else {
                        self.ram[WORK_RAM_CURSOR_INDEX] = self.cursor_index;
                        self.ram[WORK_RAM_CURSOR_REPEAT_TIMER] = self.repeat_timer;
                        self.ram[WORK_RAM_CURSOR_SPRITE_Y] = 0x50 + 0x10 * self.cursor_index;
                    }
                }
            }
            RefPhase::Exited => {}
        }

        if let FaultInjection::MutateRamAt {
            frame,
            offset,
            value,
        } = self.fault
            && frame == next_step
        {
            self.ram[offset] = value;
        }

        Ok(())
    }
}

impl WorkRam for SyntheticNes {
    fn work_ram(&self, out: &mut Vec<u8>) -> Result<(), Self::Error> {
        if matches!(self.fault, FaultInjection::RamErrorAt(f) if f == self.steps) {
            return Err("synthetic ram read fault");
        }
        out.clear();
        if let FaultInjection::TruncateRamAt { frame, len } = self.fault
            && frame == self.steps
        {
            out.extend_from_slice(&self.ram[..len]);
        } else {
            out.extend_from_slice(&self.ram);
        }
        Ok(())
    }
}

/// Builds a dense per-host-frame input tape from power-on through menu exit,
/// exercising pulses dropped on stalls, auto-repeat, reversal, and `A|Down` confirm.
fn full_dense_tape(boot_polls: u8) -> (Vec<Pad>, usize, usize) {
    let t_boot = 5 + usize::from(boot_polls); // 0-based index of boot-completion stall
    let t_skip = t_boot + 8; // intro offset +8
    let t_confirm = t_skip + 13; // 3 transition + 8 lockout + 2 title frames
    let t_menu_enter = t_confirm + 131; // sprite appears at 0x50
    let t_menu = t_confirm + 132; // first active menu tick
    let total = t_menu + 35;
    let mut tape = vec![Pad::EMPTY; total];

    // Single-frame pulses strictly inside stalls must be dropped by both hosts.
    tape[4] = Pad::RIGHT; // PowerOn stall
    tape[t_boot] = Pad::START; // Boot completion stall
    tape[t_skip + 2] = Pad::SELECT; // IntroToTitle stall +2
    tape[t_skip + 3] = Pad::B; // IntroToTitle stall +3
    tape[t_confirm + 122] = Pad::UP; // TitleToMenu stall +122
    tape[t_confirm + 124] = Pad::DOWN; // TitleToMenu stall +124

    // Active transitions.
    tape[t_skip] = Pad::START;
    tape[t_confirm] = Pad::A;

    // Menu: hold Down for 20 ticks (0->1 at +0), flip directly to Up on +20 (shared timer
    // expires -> 1->0, reloads 8), hold Up for 8 more (+28 -> 0->3), neutral at +29..+31,
    // Up tap at +32 (3->2), neutral at +33, confirm with A|Down at +34 (2->3 and exit).
    for pad in &mut tape[t_menu..t_menu + 20] {
        *pad = Pad::DOWN;
    }
    for pad in &mut tape[t_menu + 20..t_menu + 29] {
        *pad = Pad::UP;
    }
    tape[t_menu + 32] = Pad::UP;
    tape[t_menu + 34] = Pad::A | Pad::DOWN;

    (tape, t_menu_enter, t_menu)
}

#[test]
fn verifies_all_startup_conditions_through_menu_exit_ignoring_post_exit_ram_index() {
    let cases = [
        (StartupCondition::ValidExisting, 13u8, 0u64),
        (StartupCondition::InitialOrBadHeader, 42u8, 10u64),
        (StartupCondition::CorruptedPayload, 54u8, 25u64),
    ];

    for (condition, boot_polls, ref_anchor) in cases {
        let (tape, entry, _) = full_dense_tape(boot_polls);
        let len = tape.len() as u64;
        let mut reference = SyntheticNes::new(boot_polls).with_anchor(ref_anchor);
        let verified = verify(&mut reference, condition, tape).expect("matching run succeeds");

        assert_eq!(
            verified.position,
            Position {
                input: len,
                reference: ref_anchor + len,
                candidate: len,
            }
        );
        let anchor = |input| Position {
            input,
            reference: ref_anchor + input,
            candidate: input,
        };
        assert_eq!(
            verified.active_cursor,
            Some(CursorSpan {
                first: anchor(entry as u64 + 1),
                last: anchor(len - 1),
            })
        );
        assert_eq!(verified.stage, StartStage::Selected { selected: 3 });
        assert_eq!(
            verified.observation.cursor,
            Some(CursorObservation::Exited {
                sprite_y: CURSOR_SPRITE_Y_HIDDEN
            })
        );
        // Synthetic reference overwrote $00E1 and $00E6 after exit, yet verification passed.
        assert_eq!(reference.ram[WORK_RAM_CURSOR_INDEX], 0x99);
        assert_eq!(reference.ram[WORK_RAM_CURSOR_REPEAT_TIMER], 0x77);
    }
}

#[test]
fn verifies_via_from_save_and_long_intro_natural_stalls_with_dropped_pulses() {
    const SYNTH_HEADER: [u8; SAVE_HEADER_LEN] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77];
    const SYNTH_BIAS: u16 = 0x1234;

    let mut sram = [0x05u8; SAVE_RAM_LEN];
    sram[SAVE_HEADER_RANGE].copy_from_slice(&SYNTH_HEADER);
    let payload_sum: u32 = sram[1728..3838]
        .iter()
        .chain(&sram[4098..8050])
        .copied()
        .map(u32::from)
        .sum();
    let checksum = (payload_sum + u32::from(SYNTH_BIAS)) as u16;
    sram[SAVE_CHECKSUM_RANGE].copy_from_slice(&checksum.to_le_bytes());

    let classifier = SaveClassifier::new(SYNTH_HEADER, SYNTH_BIAS);
    let mut candidate = StartCandidate::from_save(Some(&sram), &classifier).expect("valid save");
    let mut reference = SyntheticNes::new(13);

    // Run through all 6 natural intro stalls (T_boot=18 + offsets 514, 848, 850, 1605, 1750, 1751)
    // injecting Start ONLY on each natural stall so every pulse must be dropped.
    let mut tape = vec![Pad::EMPTY; 18 + 1878 + 1];
    for offset in [514usize, 848, 850, 1605, 1750, 1751] {
        tape[18 + offset] = Pad::START;
    }

    let verified =
        verify_candidate(&mut reference, &mut candidate, tape).expect("intro stalls sync");
    assert_eq!(verified.stage, StartStage::Intro);
    assert_eq!(verified.observation.cursor, None);
    assert_eq!(verified.active_cursor, None);
    assert_eq!(verified.position.input, 1897);
}

#[test]
fn control_drift_flags_exact_host_frames_and_clock_values_and_stops_immediately() {
    let (tape, _, _) = full_dense_tape(42);
    // Boot-completion stall is 0-based index 47 -> 1-based frame 48.
    let mut reference = SyntheticNes::new(42)
        .with_anchor(100)
        .with_fault(FaultInjection::SkipStallAt(48));
    let err = verify(&mut reference, StartupCondition::InitialOrBadHeader, tape)
        .expect_err("skipped stall must fail");

    assert_eq!(
        err,
        RunError::Observation(
            Position {
                input: 48,
                reference: 148,
                candidate: 48,
            },
            ObserveError::Mismatch(Mismatch::NmiClock {
                expected: 43,
                actual: 42,
            })
        )
    );
    // Stopped immediately on frame 48 without advancing further.
    assert_eq!(reference.host_frame(), 148);

    // Extra stall on frame 10 (boot poll 5, 1-based frame 10).
    let (tape2, _, _) = full_dense_tape(42);
    let mut reference2 = SyntheticNes::new(42).with_fault(FaultInjection::ExtraStallAt(10));
    let err2 = verify(&mut reference2, StartupCondition::InitialOrBadHeader, tape2)
        .expect_err("extra stall must fail");
    assert_eq!(
        err2,
        RunError::Observation(
            Position {
                input: 10,
                reference: 10,
                candidate: 10,
            },
            ObserveError::Mismatch(Mismatch::NmiClock {
                expected: 4,
                actual: 5,
            })
        )
    );
}

#[test]
fn control_missed_pulse_and_unobserved_stall_latch_flag_exact_field_and_frame() {
    // 1. Reference drops a polled press (Intro skip at 0-based 55 -> 1-based frame 56).
    let (tape, _, _) = full_dense_tape(42);
    let mut reference = SyntheticNes::new(42).with_fault(FaultInjection::DropInputAt(56));
    let err = verify(&mut reference, StartupCondition::InitialOrBadHeader, tape)
        .expect_err("missed pulse must fail");
    assert_eq!(
        err,
        RunError::Observation(
            Position {
                input: 56,
                reference: 56,
                candidate: 56,
            },
            ObserveError::Mismatch(Mismatch::Held {
                expected: Pad::EMPTY,
                actual: Pad::START,
            })
        )
    );

    // 2. Reference erroneously latches a pulse injected during PowerOn stall (1-based frame 5).
    let (tape2, _, _) = full_dense_tape(42);
    let mut reference2 = SyntheticNes::new(42).with_fault(FaultInjection::LatchOnStallAt(5));
    let err2 = verify(&mut reference2, StartupCondition::InitialOrBadHeader, tape2)
        .expect_err("stall latch must fail");
    assert_eq!(
        err2,
        RunError::Observation(
            Position {
                input: 5,
                reference: 5,
                candidate: 5,
            },
            ObserveError::Mismatch(Mismatch::Held {
                expected: Pad::RIGHT,
                actual: Pad::EMPTY,
            })
        )
    );

    // 3. Mutated rising-edge register alone (`$0038`) flags `Pressed`.
    let (tape3, _, _) = full_dense_tape(42);
    let mut reference3 = SyntheticNes::new(42).with_fault(FaultInjection::MutateRamAt {
        frame: 56,
        offset: WORK_RAM_PRESSED,
        value: 0,
    });
    let err3 = verify(&mut reference3, StartupCondition::InitialOrBadHeader, tape3)
        .expect_err("missed rising edge must fail");
    assert_eq!(
        err3,
        RunError::Observation(
            Position {
                input: 56,
                reference: 56,
                candidate: 56,
            },
            ObserveError::Mismatch(Mismatch::Pressed {
                expected: Pad::EMPTY,
                actual: Pad::START,
            })
        )
    );
}

#[test]
fn control_mutated_cursor_timer_and_sprite_y_fields_including_post_confirm_sprite() {
    let (tape, t_menu_enter, t_menu) = full_dense_tape(42);
    let menu_enter_frame = (t_menu_enter + 1) as u64;
    let first_menu_frame = (t_menu + 1) as u64;
    let exit_frame = tape.len() as u64;

    // Active menu entry (+131): cursor sprite Y must already be 0x50.
    let mut r_enter = SyntheticNes::new(42).with_fault(FaultInjection::MutateRamAt {
        frame: menu_enter_frame,
        offset: WORK_RAM_CURSOR_SPRITE_Y,
        value: 0x00,
    });
    assert_eq!(
        verify(
            &mut r_enter,
            StartupCondition::InitialOrBadHeader,
            tape.clone()
        )
        .unwrap_err(),
        RunError::Observation(
            Position {
                input: menu_enter_frame,
                reference: menu_enter_frame,
                candidate: menu_enter_frame,
            },
            ObserveError::Mismatch(Mismatch::CursorSpriteY {
                expected: 0x00,
                actual: 0x50,
            })
        )
    );

    // Mutated cursor index ($00E1) on first active menu tick (Down: 0->1).
    let mut r_idx = SyntheticNes::new(42).with_fault(FaultInjection::MutateRamAt {
        frame: first_menu_frame,
        offset: WORK_RAM_CURSOR_INDEX,
        value: 2,
    });
    assert_eq!(
        verify(
            &mut r_idx,
            StartupCondition::InitialOrBadHeader,
            tape.clone()
        )
        .unwrap_err(),
        RunError::Observation(
            Position {
                input: first_menu_frame,
                reference: first_menu_frame,
                candidate: first_menu_frame,
            },
            ObserveError::Mismatch(Mismatch::CursorIndex {
                expected: 2,
                actual: 1,
            })
        )
    );

    // Mutated repeat timer ($00E6) on first active menu tick (expected timer 20).
    let mut r_timer = SyntheticNes::new(42).with_fault(FaultInjection::MutateRamAt {
        frame: first_menu_frame,
        offset: WORK_RAM_CURSOR_REPEAT_TIMER,
        value: 19,
    });
    assert_eq!(
        verify(
            &mut r_timer,
            StartupCondition::InitialOrBadHeader,
            tape.clone()
        )
        .unwrap_err(),
        RunError::Observation(
            Position {
                input: first_menu_frame,
                reference: first_menu_frame,
                candidate: first_menu_frame,
            },
            ObserveError::Mismatch(Mismatch::CursorRepeatTimer {
                expected: 19,
                actual: 20,
            })
        )
    );

    // Mutated sprite Y ($0200) while active.
    let mut r_y = SyntheticNes::new(42).with_fault(FaultInjection::MutateRamAt {
        frame: first_menu_frame,
        offset: WORK_RAM_CURSOR_SPRITE_Y,
        value: 0x70,
    });
    assert_eq!(
        verify(&mut r_y, StartupCondition::InitialOrBadHeader, tape.clone()).unwrap_err(),
        RunError::Observation(
            Position {
                input: first_menu_frame,
                reference: first_menu_frame,
                candidate: first_menu_frame,
            },
            ObserveError::Mismatch(Mismatch::CursorSpriteY {
                expected: 0x70,
                actual: 0x60,
            })
        )
    );

    // Post-confirm exit: unhidden sprite Y ($0200 != 0xF0) must fail.
    let mut r_exit = SyntheticNes::new(42).with_fault(FaultInjection::MutateRamAt {
        frame: exit_frame,
        offset: WORK_RAM_CURSOR_SPRITE_Y,
        value: 0x80,
    });
    assert_eq!(
        verify(&mut r_exit, StartupCondition::InitialOrBadHeader, tape).unwrap_err(),
        RunError::Observation(
            Position {
                input: exit_frame,
                reference: exit_frame,
                candidate: exit_frame,
            },
            ObserveError::Mismatch(Mismatch::CursorSpriteY {
                expected: 0x80,
                actual: CURSOR_SPRITE_Y_HIDDEN,
            })
        )
    );
}

#[test]
fn control_wrong_input_and_candidate_boundary_errors_leave_no_oracle_feedback() {
    // 1. Reference sees wrong button on a polled menu frame.
    let (tape, _, t_menu) = full_dense_tape(42);
    let first_menu_frame = (t_menu + 1) as u64;
    let mut reference = SyntheticNes::new(42)
        .with_fault(FaultInjection::ReplaceInputAt(first_menu_frame, Pad::LEFT));
    let mut candidate = StartCandidate::new(StartupCondition::InitialOrBadHeader);
    let err = verify_candidate(&mut reference, &mut candidate, tape.clone())
        .expect_err("wrong input must fail");
    assert_eq!(
        err,
        RunError::Observation(
            Position {
                input: first_menu_frame,
                reference: first_menu_frame,
                candidate: first_menu_frame,
            },
            ObserveError::Mismatch(Mismatch::Held {
                expected: Pad::LEFT,
                actual: Pad::DOWN,
            })
        )
    );
    // Candidate state depended strictly on the tape input (`Pad::DOWN`), never reference RAM.
    assert_eq!(candidate.observation().held, Pad::DOWN);
    assert_eq!(
        candidate.observation().cursor,
        Some(CursorObservation::Active {
            index: 1,
            repeat_timer: 20,
            sprite_y: 0x60,
        })
    );

    // 2. Opposite D-pad in tape fails on candidate cleanly.
    let mut bad_dpad = tape.clone();
    bad_dpad[10] = Pad::UP | Pad::DOWN;
    let mut r_dpad = SyntheticNes::new(42);
    assert_eq!(
        verify(&mut r_dpad, StartupCondition::InitialOrBadHeader, bad_dpad).unwrap_err(),
        RunError::Candidate(
            11,
            Fault::Backend(StartError::ImpossibleDpad(Pad::UP | Pad::DOWN))
        )
    );

    // 3. Stepping past menu exit fails on candidate with AlreadySelected.
    let mut past_exit = tape;
    past_exit.push(Pad::EMPTY);
    let extra_frame = past_exit.len() as u64;
    let mut r_extra = SyntheticNes::new(42);
    assert_eq!(
        verify(
            &mut r_extra,
            StartupCondition::InitialOrBadHeader,
            past_exit
        )
        .unwrap_err(),
        RunError::Candidate(
            extra_frame,
            Fault::Backend(StartError::AlreadySelected { selected: 3 })
        )
    );
}

#[test]
fn kit_oracle_contract_errors_and_observation_helpers() {
    // Empty inputs rejected.
    let mut reference = SyntheticNes::new(42);
    assert_eq!(
        verify(&mut reference, StartupCondition::InitialOrBadHeader, []),
        Err(RunError::Empty)
    );

    // Blank identity rejected before stepping.
    let mut blank_id = SyntheticNes::new(42);
    blank_id.boundary = " ";
    assert_eq!(
        verify(
            &mut blank_id,
            StartupCondition::InitialOrBadHeader,
            [Pad::EMPTY]
        ),
        Err(RunError::Reference(0, Fault::UnknownOrigin))
    );

    // Host step error from reference.
    let mut bad_step =
        SyntheticNes::new(42).with_fault(FaultInjection::BadHostStepAt { frame: 2, delta: 2 });
    assert_eq!(
        verify(
            &mut bad_step,
            StartupCondition::InitialOrBadHeader,
            [Pad::EMPTY, Pad::EMPTY]
        ),
        Err(RunError::Reference(
            2,
            Fault::HostStep {
                before: 1,
                after: 3
            }
        ))
    );

    // Reference advance error and work_ram error.
    let mut adv_err = SyntheticNes::new(42).with_fault(FaultInjection::AdvanceErrorAt(1));
    assert_eq!(
        verify(
            &mut adv_err,
            StartupCondition::InitialOrBadHeader,
            [Pad::EMPTY]
        ),
        Err(RunError::Reference(
            1,
            Fault::Backend("synthetic advance fault")
        ))
    );

    let mut ram_err = SyntheticNes::new(42).with_fault(FaultInjection::RamErrorAt(1));
    assert_eq!(
        verify(
            &mut ram_err,
            StartupCondition::InitialOrBadHeader,
            [Pad::EMPTY]
        ),
        Err(RunError::Observation(
            Position {
                input: 1,
                reference: 1,
                candidate: 1
            },
            ObserveError::WorkRam("synthetic ram read fault")
        ))
    );

    // Truncated work RAM rejected cleanly without panicking.
    let mut short_ram = SyntheticNes::new(42).with_fault(FaultInjection::TruncateRamAt {
        frame: 1,
        len: WORK_RAM_MIN_LEN - 1,
    });
    assert_eq!(
        verify(
            &mut short_ram,
            StartupCondition::InitialOrBadHeader,
            [Pad::EMPTY]
        ),
        Err(RunError::Observation(
            Position {
                input: 1,
                reference: 1,
                candidate: 1
            },
            ObserveError::WorkRamTooShort {
                actual: WORK_RAM_MIN_LEN - 1,
                min: WORK_RAM_MIN_LEN,
            }
        ))
    );

    // Direct Observation::from_work_ram and first_mismatch cover cross-phase states and Display.
    assert!(Observation::from_work_ram(&[0u8; WORK_RAM_MIN_LEN - 1], StartStage::Boot).is_none());
    let active = Observation {
        nmi_clock: 1,
        held: Pad::DOWN,
        pressed: Pad::DOWN,
        cursor: Some(CursorObservation::Active {
            index: 1,
            repeat_timer: 20,
            sprite_y: 0x60,
        }),
    };
    // The highest observed address is the cursor sprite at $0200. Exercise
    // the exact lower bound with offsets independent of the public constants.
    let mut minimal = [0; 0x201];
    minimal[0x30] = 1;
    minimal[0x35] = 0x04;
    minimal[0x38] = 0x04;
    minimal[0xe1] = 1;
    minimal[0xe6] = 20;
    minimal[0x200] = 0x60;
    assert_eq!(
        Observation::from_work_ram(&minimal, StartStage::Menu),
        Some(active)
    );
    let exited = Observation {
        cursor: Some(CursorObservation::Exited {
            sprite_y: CURSOR_SPRITE_Y_HIDDEN,
        }),
        ..active
    };
    let mismatch = active.first_mismatch(exited).expect("phase differs");
    assert_eq!(mismatch.field(), "cursor_state");
    assert!(mismatch.to_string().contains("cursor_state"));
    assert_eq!(active.first_mismatch(active), None);
}

#[test]
fn segmented_verification_reports_only_the_cursor_fields_observed_in_each_call() {
    let (tape, entry, _) = full_dense_tape(42);
    let mut reference = SyntheticNes::new(42).with_anchor(7);
    let mut candidate = StartCandidate::new(StartupCondition::InitialOrBadHeader);
    let mut chunk = |part: &[Pad]| {
        verify_candidate(&mut reference, &mut candidate, part.iter().copied()).unwrap()
    };
    let prefix = chunk(&tape[..entry]);
    assert!(prefix.active_cursor.is_none());
    let visible = chunk(&tape[entry..=entry]);
    assert_eq!(
        visible.active_cursor,
        Some(CursorSpan {
            first: visible.position,
            last: visible.position
        })
    );
    let end = tape.len() - 1;
    let on_menu = chunk(&tape[entry + 1..end]);
    let first = Position {
        input: 1,
        candidate: entry as u64 + 2,
        reference: entry as u64 + 9,
    };
    assert_eq!(
        on_menu.active_cursor,
        Some(CursorSpan {
            first,
            last: on_menu.position
        })
    );
    let exited = chunk(&tape[end..]);
    assert_eq!(exited.active_cursor, None);
    assert_eq!(
        exited.observation.cursor,
        Some(CursorObservation::Exited {
            sprite_y: CURSOR_SPRITE_Y_HIDDEN
        })
    );
}

#[test]
fn custom_candidate_interface_propagates_observations_and_candidate_faults() {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum CustomError {
        Start(StartError),
        Injected,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum CustomFault {
        None,
        FailAt(u64),
        SkipHostStepAt(u64),
        DriftCursorIndexAt(u64),
    }

    struct CustomCandidate {
        inner: StartCandidate,
        steps: u64,
        fault: CustomFault,
    }

    impl CustomCandidate {
        fn new(condition: StartupCondition, fault: CustomFault) -> Self {
            Self {
                inner: StartCandidate::new(condition),
                steps: 0,
                fault,
            }
        }
    }

    impl EmulatorBackend for CustomCandidate {
        type Input = Pad;
        type Error = CustomError;

        fn identity(&self) -> Identity<'_> {
            Identity {
                producer: "custom-candidate",
                boundary: "host frame",
            }
        }

        fn host_frame(&self) -> u64 {
            self.inner.host_frame()
        }

        fn advance(&mut self, input: &Pad) -> Result<(), Self::Error> {
            let next = self.steps + 1;
            self.steps = next;
            match self.fault {
                CustomFault::FailAt(f) if f == next => Err(CustomError::Injected),
                CustomFault::SkipHostStepAt(f) if f == next => Ok(()),
                _ => self.inner.advance(input).map_err(CustomError::Start),
            }
        }
    }

    impl Candidate for CustomCandidate {
        fn stage(&self) -> StartStage {
            self.inner.stage()
        }

        fn observation(&self) -> Observation {
            let mut obs = self.inner.observation();
            if let CustomFault::DriftCursorIndexAt(f) = self.fault
                && f == self.steps
                && let Some(CursorObservation::Active {
                    index,
                    repeat_timer,
                    sprite_y,
                }) = obs.cursor
            {
                obs.cursor = Some(CursorObservation::Active {
                    index: (index + 1) % 4,
                    repeat_timer,
                    sprite_y,
                });
            }
            obs
        }
    }

    let (tape, entry, t_menu) = full_dense_tape(13);
    let len = tape.len() as u64;

    // Positive: custom Candidate matches SyntheticNes with exact CursorSpan.
    let mut reference = SyntheticNes::new(13).with_anchor(5);
    let mut candidate = CustomCandidate::new(StartupCondition::ValidExisting, CustomFault::None);
    let verified =
        verify_candidate(&mut reference, &mut candidate, tape.clone()).expect("custom matches");
    assert_eq!(
        verified.position,
        Position {
            input: len,
            reference: 5 + len,
            candidate: len,
        }
    );
    assert_eq!(
        verified.active_cursor,
        Some(CursorSpan {
            first: Position {
                input: entry as u64 + 1,
                reference: 5 + entry as u64 + 1,
                candidate: entry as u64 + 1,
            },
            last: Position {
                input: len - 1,
                reference: 5 + len - 1,
                candidate: len - 1,
            },
        })
    );
    assert_eq!(verified.stage, StartStage::Selected { selected: 3 });

    // Negative: custom candidate error propagates as Fault::Backend.
    let mut r_err = SyntheticNes::new(13);
    let mut c_err = CustomCandidate::new(StartupCondition::ValidExisting, CustomFault::FailAt(7));
    assert_eq!(
        verify_candidate(&mut r_err, &mut c_err, tape.clone()).unwrap_err(),
        RunError::Candidate(7, Fault::Backend(CustomError::Injected))
    );

    // Negative: missing candidate host step fails closed with Fault::HostStep.
    let mut r_skip = SyntheticNes::new(13);
    let mut c_skip = CustomCandidate::new(
        StartupCondition::ValidExisting,
        CustomFault::SkipHostStepAt(9),
    );
    assert_eq!(
        verify_candidate(&mut r_skip, &mut c_skip, tape.clone()).unwrap_err(),
        RunError::Candidate(
            9,
            Fault::HostStep {
                before: 8,
                after: 8,
            }
        )
    );

    // Negative: candidate cursor drift is caught at the exact active menu frame.
    let first_menu_frame = (t_menu + 1) as u64;
    let mut r_drift = SyntheticNes::new(13);
    let mut c_drift = CustomCandidate::new(
        StartupCondition::ValidExisting,
        CustomFault::DriftCursorIndexAt(first_menu_frame),
    );
    assert_eq!(
        verify_candidate(&mut r_drift, &mut c_drift, tape).unwrap_err(),
        RunError::Observation(
            Position {
                input: first_menu_frame,
                reference: first_menu_frame,
                candidate: first_menu_frame,
            },
            ObserveError::Mismatch(Mismatch::CursorIndex {
                expected: 1,
                actual: 2,
            })
        )
    );
}
