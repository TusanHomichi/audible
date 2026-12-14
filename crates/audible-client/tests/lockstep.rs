//! GPU-free `kit-oracle` lockstep tests exercising [`InertStartupHost`] via
//! [`InertStartupCandidate`] and [`audible_verify::verify_candidate`] with
//! ordinary Bevy `KeyCode` press/release edges.

use std::collections::BTreeMap;

use audible_client::scenario::{synthetic_classifier, synthetic_save};
use audible_client::{
    ClientError, InertStartupCandidate, InertStartupHost, KeyBindings, StartupDriver,
    StartupHostState,
};
use audible_core::{CURSOR_SPRITE_Y_HIDDEN, Pad, StartError, StartStage, StartupCondition};
use audible_verify::{
    CursorObservation, CursorSpan, Mismatch, ObserveError, WORK_RAM_CURSOR_INDEX,
    WORK_RAM_CURSOR_REPEAT_TIMER, WORK_RAM_CURSOR_SPRITE_Y, WORK_RAM_HELD, WORK_RAM_NMI_CLOCK,
    WORK_RAM_PRESSED, verify_candidate,
};
use bevy::ecs::message::{MessageReader, Messages};
use bevy::input::ButtonState;
use bevy::input::keyboard::KeyboardInput;
use bevy::prelude::*;
use kit_bevy_host::HostError;
use kit_oracle::backend::{EmulatorBackend, Identity, WorkRam};
use kit_oracle::lockstep::{Fault, Position, RunError};

/// Independent Pad-to-key fixture for the default keyboard layout, written
/// directly against `Pad` constants without consulting [`KeyBindings`].
fn independent_pad_to_keys(pad: Pad, out: &mut Vec<KeyCode>) {
    if pad.contains(Pad::A) {
        out.push(KeyCode::KeyX);
    }
    if pad.contains(Pad::B) {
        out.push(KeyCode::KeyZ);
    }
    if pad.contains(Pad::SELECT) {
        out.push(KeyCode::ShiftRight);
    }
    if pad.contains(Pad::START) {
        out.push(KeyCode::Enter);
    }
    if pad.contains(Pad::UP) {
        out.push(KeyCode::ArrowUp);
    }
    if pad.contains(Pad::DOWN) {
        out.push(KeyCode::ArrowDown);
    }
    if pad.contains(Pad::LEFT) {
        out.push(KeyCode::ArrowLeft);
    }
    if pad.contains(Pad::RIGHT) {
        out.push(KeyCode::ArrowRight);
    }
}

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

#[derive(Debug, Clone, Copy)]
enum RefFault {
    None,
    SkipStallAt(u64),
    MutateRamAt {
        frame: u64,
        offset: usize,
        value: u8,
    },
}

/// Independent zero-ROM synthetic NES work-RAM reference (no `StartMachine` reuse).
struct SyntheticReference {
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
    fault: RefFault,
}

impl SyntheticReference {
    fn new(boot_polls: u8) -> Self {
        let mut ram = [0u8; 0x0800];
        ram[WORK_RAM_CURSOR_INDEX] = 0xAA;
        ram[WORK_RAM_CURSOR_REPEAT_TIMER] = 0xBB;
        ram[WORK_RAM_CURSOR_SPRITE_Y] = 0xCC;
        Self {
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
            fault: RefFault::None,
        }
    }

    fn with_anchor(mut self, host_frame: u64) -> Self {
        self.host_frame = host_frame;
        self
    }

    fn with_fault(mut self, fault: RefFault) -> Self {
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
}

impl EmulatorBackend for SyntheticReference {
    type Input = Pad;
    type Error = &'static str;

    fn identity(&self) -> Identity<'_> {
        Identity {
            producer: "synthetic-client-reference",
            boundary: "nmi-end",
        }
    }

    fn host_frame(&self) -> u64 {
        self.host_frame
    }

    fn advance(&mut self, input: &Pad) -> Result<(), Self::Error> {
        let next_step = self.steps + 1;
        self.steps = next_step;
        self.host_frame = self.host_frame.wrapping_add(1);

        let mut stalled = self.is_natural_stall();
        if matches!(self.fault, RefFault::SkipStallAt(f) if f == next_step) {
            stalled = false;
        }

        if !stalled {
            self.nmi_clock = self.nmi_clock.wrapping_add(1);
            let prev = self.held;
            self.held = *input;
            self.pressed = input.rising_edge_from(prev);
        }
        self.ram[WORK_RAM_NMI_CLOCK] = self.nmi_clock;
        self.ram[WORK_RAM_HELD] = self.held.to_serial_bits();
        self.ram[WORK_RAM_PRESSED] = self.pressed.to_serial_bits();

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
                        self.ram[WORK_RAM_CURSOR_INDEX] = 0x99;
                        self.ram[WORK_RAM_CURSOR_REPEAT_TIMER] = 0x77;
                    } else {
                        self.ram[WORK_RAM_CURSOR_INDEX] = self.cursor_index;
                        self.ram[WORK_RAM_CURSOR_REPEAT_TIMER] = self.repeat_timer;
                        self.ram[WORK_RAM_CURSOR_SPRITE_Y] = 0x50 + 0x10 * self.cursor_index;
                    }
                }
            }
            RefPhase::Exited => {}
        }

        if let RefFault::MutateRamAt {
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

impl WorkRam for SyntheticReference {
    fn work_ram(&self, out: &mut Vec<u8>) -> Result<(), Self::Error> {
        out.clear();
        out.extend_from_slice(&self.ram);
        Ok(())
    }
}

/// Dense per-host-frame input tape exercising stall pulses, transitions,
/// sustained holds, zero-gap direction reversal, and `A|Down` confirm.
fn full_dense_tape(boot_polls: u8) -> (Vec<Pad>, usize, usize, usize) {
    let t_boot = 5 + usize::from(boot_polls);
    let t_skip = t_boot + 8;
    let t_confirm = t_skip + 13;
    let t_menu_enter = t_confirm + 131;
    let t_menu = t_confirm + 132;
    let total = t_menu + 35;
    let mut tape = vec![Pad::EMPTY; total];

    tape[4] = Pad::RIGHT;
    tape[t_boot] = Pad::START;
    tape[t_skip + 2] = Pad::SELECT;
    tape[t_skip + 3] = Pad::B;
    tape[t_confirm + 122] = Pad::UP;
    tape[t_confirm + 124] = Pad::DOWN;

    tape[t_skip] = Pad::START;
    tape[t_confirm] = Pad::A;

    for pad in &mut tape[t_menu..t_menu + 20] {
        *pad = Pad::DOWN;
    }
    for pad in &mut tape[t_menu + 20..t_menu + 29] {
        *pad = Pad::UP;
    }
    tape[t_menu + 32] = Pad::UP;
    tape[t_menu + 34] = Pad::A | Pad::DOWN;

    (tape, t_skip, t_menu_enter, t_menu)
}

#[derive(Resource, Default)]
struct RecordedEdges {
    step: u64,
    by_step: BTreeMap<u64, Vec<(KeyCode, ButtonState)>>,
}

fn record_fixed_keyboard_edges(
    mut reader: MessageReader<KeyboardInput>,
    mut log: ResMut<RecordedEdges>,
) {
    log.step += 1;
    let step = log.step;
    let mut edges: Vec<(KeyCode, ButtonState)> =
        reader.read().map(|msg| (msg.key_code, msg.state)).collect();
    if !edges.is_empty() {
        edges.sort_by_key(|&(key, state)| (key, matches!(state, ButtonState::Released)));
        log.by_step.insert(step, edges);
    }
}

fn inert_candidate<F>(
    condition: StartupCondition,
    bindings: KeyBindings,
    pad_to_keys: F,
) -> InertStartupCandidate<F>
where
    F: FnMut(Pad, &mut Vec<KeyCode>),
{
    let state = StartupHostState::new(condition, bindings).expect("valid bindings");
    InertStartupHost::new(state).into_candidate(pad_to_keys)
}

#[test]
fn inert_host_verifies_all_startup_conditions_through_real_keyboard_edges_and_cursor_span() {
    let classifier = synthetic_classifier();
    let cases = [
        (StartupCondition::ValidExisting, 13u8, 0u64),
        (StartupCondition::InitialOrBadHeader, 42u8, 11u64),
        (StartupCondition::CorruptedPayload, 54u8, 29u64),
    ];

    for (condition, boot_polls, ref_anchor) in cases {
        let (tape, t_skip, entry, t_menu) = full_dense_tape(boot_polls);
        let len = tape.len() as u64;
        let save = synthetic_save(condition);
        let state = StartupHostState::from_save(
            save.as_ref().map(|bytes| bytes.as_slice()),
            &classifier,
            KeyBindings::default(),
        )
        .expect("classify synthetic save");
        let mut host = InertStartupHost::new(state);
        host.app_mut()
            .init_resource::<RecordedEdges>()
            .add_systems(FixedUpdate, record_fixed_keyboard_edges);

        let mut candidate = host.into_candidate(independent_pad_to_keys);
        let mut reference = SyntheticReference::new(boot_polls).with_anchor(ref_anchor);
        let verified = verify_candidate(&mut reference, &mut candidate, tape)
            .expect("InertStartupHost lockstep verification succeeds");

        let anchor = |input| Position {
            input,
            reference: ref_anchor + input,
            candidate: input,
        };
        assert_eq!(verified.position, anchor(len));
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
                sprite_y: CURSOR_SPRITE_Y_HIDDEN,
            })
        );

        let mut host = candidate.into_host();
        let fixed = host.app().world().resource::<Time<Fixed>>();
        assert_eq!(fixed.elapsed(), fixed.timestep() * (len as u32));
        host.verify_probe().expect("final probe matches");

        // Prove ordinary Bevy KeyboardInput edges drove stalls, holds, reversal, and exit.
        let edges = host.app().world().resource::<RecordedEdges>();
        assert_eq!(edges.step, len);
        assert_eq!(
            edges.by_step.get(&5),
            Some(&vec![(KeyCode::ArrowRight, ButtonState::Pressed)])
        );
        assert_eq!(
            edges.by_step.get(&6),
            Some(&vec![(KeyCode::ArrowRight, ButtonState::Released)])
        );
        assert_eq!(
            edges.by_step.get(&(t_skip as u64 + 1)),
            Some(&vec![(KeyCode::Enter, ButtonState::Pressed)])
        );
        assert_eq!(
            edges.by_step.get(&(t_menu as u64 + 1)),
            Some(&vec![(KeyCode::ArrowDown, ButtonState::Pressed)])
        );
        for held_step in (t_menu as u64 + 2)..=(t_menu as u64 + 20) {
            assert!(
                !edges.by_step.contains_key(&held_step),
                "sustained Down hold must emit no duplicate edges at step {held_step}"
            );
        }
        let reversal = edges
            .by_step
            .get(&(t_menu as u64 + 21))
            .expect("zero-gap Down->Up reversal emits both edges");
        assert_eq!(reversal.len(), 2);
        assert!(reversal.contains(&(KeyCode::ArrowDown, ButtonState::Released)));
        assert!(reversal.contains(&(KeyCode::ArrowUp, ButtonState::Pressed)));
        let exit_edges = edges
            .by_step
            .get(&len)
            .expect("A|Down confirm emits both press edges");
        assert_eq!(exit_edges.len(), 2);
        assert!(exit_edges.contains(&(KeyCode::KeyX, ButtonState::Pressed)));
        assert!(exit_edges.contains(&(KeyCode::ArrowDown, ButtonState::Pressed)));
    }

    // Positive: custom non-default bindings + segmented verification with zero-step updates.
    let custom = KeyBindings {
        a: KeyCode::KeyJ,
        b: KeyCode::KeyK,
        select: KeyCode::KeyU,
        start: KeyCode::KeyI,
        up: KeyCode::KeyW,
        down: KeyCode::KeyS,
        left: KeyCode::KeyA,
        right: KeyCode::KeyD,
    };
    let (tape, _, entry, _) = full_dense_tape(13);
    let mut reference = SyntheticReference::new(13).with_anchor(7);
    let mut candidate = inert_candidate(StartupCondition::ValidExisting, custom, |pad, out| {
        if pad.contains(Pad::A) {
            out.push(KeyCode::KeyJ);
        }
        if pad.contains(Pad::B) {
            out.push(KeyCode::KeyK);
        }
        if pad.contains(Pad::SELECT) {
            out.push(KeyCode::KeyU);
        }
        if pad.contains(Pad::START) {
            out.push(KeyCode::KeyI);
        }
        if pad.contains(Pad::UP) {
            out.push(KeyCode::KeyW);
        }
        if pad.contains(Pad::DOWN) {
            out.push(KeyCode::KeyS);
        }
        if pad.contains(Pad::LEFT) {
            out.push(KeyCode::KeyA);
        }
        if pad.contains(Pad::RIGHT) {
            out.push(KeyCode::KeyD);
        }
    });

    let prefix = verify_candidate(
        &mut reference,
        &mut candidate,
        tape[..entry].iter().copied(),
    )
    .unwrap();
    assert_eq!(prefix.active_cursor, None);
    // Zero-step presentation update between segments must not disturb lockstep clocks.
    candidate.host_mut().app_mut().update();
    let visible = verify_candidate(
        &mut reference,
        &mut candidate,
        tape[entry..=entry].iter().copied(),
    )
    .unwrap();
    assert_eq!(
        visible.active_cursor,
        Some(CursorSpan {
            first: visible.position,
            last: visible.position,
        })
    );
    let end = tape.len() - 1;
    let on_menu = verify_candidate(
        &mut reference,
        &mut candidate,
        tape[entry + 1..end].iter().copied(),
    )
    .unwrap();
    assert_eq!(
        on_menu.active_cursor,
        Some(CursorSpan {
            first: Position {
                input: 1,
                reference: entry as u64 + 9,
                candidate: entry as u64 + 2,
            },
            last: on_menu.position,
        })
    );
    let exited =
        verify_candidate(&mut reference, &mut candidate, tape[end..].iter().copied()).unwrap();
    assert_eq!(exited.active_cursor, None);
    assert_eq!(exited.stage, StartStage::Selected { selected: 3 });
}

#[test]
fn negative_control_wrong_mapping_fails_at_exact_frame_and_field() {
    let (tape, t_skip, _, t_menu) = full_dense_tape(13);

    // 1. Host rebinds Start to KeyP while independent fixture still presses Enter.
    let rebound = KeyBindings {
        start: KeyCode::KeyP,
        ..KeyBindings::default()
    };
    let mut ref_start = SyntheticReference::new(13);
    let mut cand_start = inert_candidate(
        StartupCondition::ValidExisting,
        rebound,
        independent_pad_to_keys,
    );
    let skip_frame = t_skip as u64 + 1;
    assert_eq!(
        verify_candidate(&mut ref_start, &mut cand_start, tape.clone()).unwrap_err(),
        RunError::Observation(
            Position {
                input: skip_frame,
                reference: skip_frame,
                candidate: skip_frame,
            },
            ObserveError::Mismatch(Mismatch::Held {
                expected: Pad::START,
                actual: Pad::EMPTY,
            })
        )
    );
    assert_eq!(ref_start.host_frame(), skip_frame);

    // 2. Fixture swaps Up and Down while host keeps default bindings:
    //    stall pulses in TitleToMenu are still dropped; fails on first polled menu tick.
    let mut ref_swap = SyntheticReference::new(13);
    let mut cand_swap = inert_candidate(
        StartupCondition::ValidExisting,
        KeyBindings::default(),
        |pad, out| {
            independent_pad_to_keys(pad.difference(Pad::UP | Pad::DOWN), out);
            if pad.contains(Pad::UP) {
                out.push(KeyCode::ArrowDown);
            }
            if pad.contains(Pad::DOWN) {
                out.push(KeyCode::ArrowUp);
            }
        },
    );
    let first_menu_frame = t_menu as u64 + 1;
    assert_eq!(
        verify_candidate(&mut ref_swap, &mut cand_swap, tape).unwrap_err(),
        RunError::Observation(
            Position {
                input: first_menu_frame,
                reference: first_menu_frame,
                candidate: first_menu_frame,
            },
            ObserveError::Mismatch(Mismatch::Held {
                expected: Pad::DOWN,
                actual: Pad::UP,
            })
        )
    );
}

#[test]
fn negative_control_missing_frame_fails_closed() {
    let (tape, _, _, _) = full_dense_tape(13);

    // 1. Virtual clock paused -> FixedUpdate runs 0 times -> ClientError::MissingStep.
    let mut ref_pause = SyntheticReference::new(13);
    let mut cand_pause = inert_candidate(
        StartupCondition::ValidExisting,
        KeyBindings::default(),
        independent_pad_to_keys,
    );
    verify_candidate(&mut ref_pause, &mut cand_pause, tape[..10].iter().copied()).unwrap();
    cand_pause
        .host_mut()
        .app_mut()
        .world_mut()
        .resource_mut::<Time<Virtual>>()
        .pause();
    assert_eq!(
        verify_candidate(
            &mut ref_pause,
            &mut cand_pause,
            tape[10..15].iter().copied(),
        )
        .unwrap_err(),
        RunError::Candidate(1, Fault::Backend(ClientError::MissingStep))
    );
    assert_eq!(cand_pause.host_frame(), 10);

    // 2. Double fixed step on one host update -> ClientError::MissingStep.
    let mut ref_double = SyntheticReference::new(13);
    let mut cand_double = inert_candidate(
        StartupCondition::ValidExisting,
        KeyBindings::default(),
        independent_pad_to_keys,
    );
    verify_candidate(
        &mut ref_double,
        &mut cand_double,
        tape[..10].iter().copied(),
    )
    .unwrap();
    cand_double
        .host_mut()
        .app_mut()
        .world_mut()
        .resource_mut::<Time<Virtual>>()
        .set_relative_speed_f64(2.5);
    assert_eq!(
        verify_candidate(
            &mut ref_double,
            &mut cand_double,
            tape[10..15].iter().copied(),
        )
        .unwrap_err(),
        RunError::Candidate(1, Fault::Backend(ClientError::MissingStep))
    );

    // 3. Removing Messages<KeyboardInput> fails closed without advancing host_frame.
    let mut ref_missing_res = SyntheticReference::new(13);
    let mut cand_missing_res = inert_candidate(
        StartupCondition::ValidExisting,
        KeyBindings::default(),
        independent_pad_to_keys,
    );
    verify_candidate(
        &mut ref_missing_res,
        &mut cand_missing_res,
        tape[..5].iter().copied(),
    )
    .unwrap();
    cand_missing_res
        .host_mut()
        .app_mut()
        .world_mut()
        .remove_resource::<Messages<KeyboardInput>>();
    assert_eq!(
        verify_candidate(
            &mut ref_missing_res,
            &mut cand_missing_res,
            tape[5..10].iter().copied(),
        )
        .unwrap_err(),
        RunError::Candidate(
            1,
            Fault::Backend(ClientError::Host(HostError::MissingResource(
                "Messages<KeyboardInput>"
            )))
        )
    );
    assert_eq!(cand_missing_res.host_frame(), 5);

    // 4. Reference frame-clock drift (skipped boot-completion stall on frame 19) -> Mismatch::NmiClock.
    let mut ref_stall = SyntheticReference::new(13).with_fault(RefFault::SkipStallAt(19));
    let mut cand_stall = inert_candidate(
        StartupCondition::ValidExisting,
        KeyBindings::default(),
        independent_pad_to_keys,
    );
    assert_eq!(
        verify_candidate(&mut ref_stall, &mut cand_stall, tape).unwrap_err(),
        RunError::Observation(
            Position {
                input: 19,
                reference: 19,
                candidate: 19,
            },
            ObserveError::Mismatch(Mismatch::NmiClock {
                expected: 14,
                actual: 13,
            })
        )
    );
}

#[test]
fn negative_control_cursor_and_edge_drift_fail_at_exact_frame() {
    let (tape, t_skip, _, t_menu) = full_dense_tape(13);
    let skip_frame = t_skip as u64 + 1;
    let first_menu_frame = t_menu as u64 + 1;
    let release_frame = (t_menu + 29) as u64 + 1;
    let exit_frame = tape.len() as u64;

    // 1. Edge drift: sticky ArrowUp fails to release on neutral frame t_menu + 29.
    let mut frame = 0u64;
    let mut ref_sticky = SyntheticReference::new(13);
    let mut cand_sticky = inert_candidate(
        StartupCondition::ValidExisting,
        KeyBindings::default(),
        move |pad, out| {
            frame += 1;
            independent_pad_to_keys(pad, out);
            if frame == release_frame {
                out.push(KeyCode::ArrowUp);
            }
        },
    );
    assert_eq!(
        verify_candidate(&mut ref_sticky, &mut cand_sticky, tape.clone()).unwrap_err(),
        RunError::Observation(
            Position {
                input: release_frame,
                reference: release_frame,
                candidate: release_frame,
            },
            ObserveError::Mismatch(Mismatch::Held {
                expected: Pad::EMPTY,
                actual: Pad::UP,
            })
        )
    );

    // 2. Edge drift: dropped/delayed ArrowDown press on first active menu frame.
    let mut frame2 = 0u64;
    let mut ref_delay = SyntheticReference::new(13);
    let mut cand_delay = inert_candidate(
        StartupCondition::ValidExisting,
        KeyBindings::default(),
        move |pad, out| {
            frame2 += 1;
            if frame2 != first_menu_frame {
                independent_pad_to_keys(pad, out);
            }
        },
    );
    assert_eq!(
        verify_candidate(&mut ref_delay, &mut cand_delay, tape.clone()).unwrap_err(),
        RunError::Observation(
            Position {
                input: first_menu_frame,
                reference: first_menu_frame,
                candidate: first_menu_frame,
            },
            ObserveError::Mismatch(Mismatch::Held {
                expected: Pad::DOWN,
                actual: Pad::EMPTY,
            })
        )
    );

    // 3. Rising-edge register drift ($0038 mutated on intro skip).
    let mut ref_edge = SyntheticReference::new(13).with_fault(RefFault::MutateRamAt {
        frame: skip_frame,
        offset: WORK_RAM_PRESSED,
        value: 0,
    });
    let mut cand_edge = inert_candidate(
        StartupCondition::ValidExisting,
        KeyBindings::default(),
        independent_pad_to_keys,
    );
    assert_eq!(
        verify_candidate(&mut ref_edge, &mut cand_edge, tape.clone()).unwrap_err(),
        RunError::Observation(
            Position {
                input: skip_frame,
                reference: skip_frame,
                candidate: skip_frame,
            },
            ObserveError::Mismatch(Mismatch::Pressed {
                expected: Pad::EMPTY,
                actual: Pad::START,
            })
        )
    );

    // 4. Cursor drift on $00E1 (index), $00E6 (repeat timer), $0200 (active & post-exit sprite Y).
    let cursor_cases = [
        (
            first_menu_frame,
            WORK_RAM_CURSOR_INDEX,
            2,
            Mismatch::CursorIndex {
                expected: 2,
                actual: 1,
            },
        ),
        (
            first_menu_frame,
            WORK_RAM_CURSOR_REPEAT_TIMER,
            19,
            Mismatch::CursorRepeatTimer {
                expected: 19,
                actual: 20,
            },
        ),
        (
            first_menu_frame,
            WORK_RAM_CURSOR_SPRITE_Y,
            0x70,
            Mismatch::CursorSpriteY {
                expected: 0x70,
                actual: 0x60,
            },
        ),
        (
            exit_frame,
            WORK_RAM_CURSOR_SPRITE_Y,
            0x80,
            Mismatch::CursorSpriteY {
                expected: 0x80,
                actual: CURSOR_SPRITE_Y_HIDDEN,
            },
        ),
    ];
    for (fault_frame, offset, value, expected_mismatch) in cursor_cases {
        let mut ref_cursor = SyntheticReference::new(13).with_fault(RefFault::MutateRamAt {
            frame: fault_frame,
            offset,
            value,
        });
        let mut cand_cursor = inert_candidate(
            StartupCondition::ValidExisting,
            KeyBindings::default(),
            independent_pad_to_keys,
        );
        assert_eq!(
            verify_candidate(&mut ref_cursor, &mut cand_cursor, tape.clone()).unwrap_err(),
            RunError::Observation(
                Position {
                    input: fault_frame,
                    reference: fault_frame,
                    candidate: fault_frame,
                },
                ObserveError::Mismatch(expected_mismatch)
            )
        );
    }

    // 5. Opposite D-pad and post-exit candidate boundary errors through KeyCode edges.
    let mut bad_dpad = tape.clone();
    bad_dpad[10] = Pad::UP | Pad::DOWN;
    let mut ref_dpad = SyntheticReference::new(13);
    let mut cand_dpad = inert_candidate(
        StartupCondition::ValidExisting,
        KeyBindings::default(),
        independent_pad_to_keys,
    );
    assert_eq!(
        verify_candidate(&mut ref_dpad, &mut cand_dpad, bad_dpad).unwrap_err(),
        RunError::Candidate(
            11,
            Fault::Backend(ClientError::Start(StartError::ImpossibleDpad(
                Pad::UP | Pad::DOWN
            )))
        )
    );

    let mut past_exit = tape;
    past_exit.push(Pad::EMPTY);
    let extra_frame = past_exit.len() as u64;
    let mut ref_extra = SyntheticReference::new(13);
    let mut cand_extra = inert_candidate(
        StartupCondition::ValidExisting,
        KeyBindings::default(),
        independent_pad_to_keys,
    );
    assert_eq!(
        verify_candidate(&mut ref_extra, &mut cand_extra, past_exit).unwrap_err(),
        RunError::Candidate(
            extra_frame,
            Fault::Backend(ClientError::Start(StartError::AlreadySelected {
                selected: 3
            }))
        )
    );
}
