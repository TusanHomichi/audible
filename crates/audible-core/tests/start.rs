//! Public startup API, independent frame checkpoints and controller edge cases.

use audible_core::clock::{ClockStep, PadClock};
use audible_core::menu::{
    CURSOR_SPRITE_Y_BASE, CURSOR_SPRITE_Y_HIDDEN, CursorEvent, FourChoiceCursor,
    REPEAT_INITIAL_TICKS, REPEAT_INTERVAL_TICKS,
};
use audible_core::pad::Pad;
use audible_core::{
    BOOT_POLLS_CORRUPTED_PAYLOAD, BOOT_POLLS_INITIAL_OR_BAD_HEADER, BOOT_POLLS_VALID_EXISTING,
    INTRO_DEMO_ENTRY_OFFSET, INTRO_NATURAL_STALL_OFFSETS, INTRO_SKIP_ACCEPT_OFFSET,
    INTRO_SKIP_TRANSITION_FRAMES, POWER_ON_STALL_FRAMES, StartError, StartEvent, StartMachine,
    StartStage, StartStep, StartupCondition, TITLE_LOCKOUT_TICKS, TITLE_TO_MENU_FRAMES,
    TITLE_TO_MENU_STALL_OFFSETS,
};

fn all_valid_pads() -> Vec<Pad> {
    (0u8..=u8::MAX)
        .map(Pad::from_serial_bits)
        .filter(|pad| !pad.has_opposite_dpad())
        .collect()
}

fn all_invalid_pads() -> Vec<Pad> {
    (0u8..=u8::MAX)
        .map(Pad::from_serial_bits)
        .filter(|pad| pad.has_opposite_dpad())
        .collect()
}

fn expected_t_boot(condition: StartupCondition) -> u64 {
    u64::from(POWER_ON_STALL_FRAMES) + u64::from(condition.boot_polled_ticks())
}

fn step_idle(machine: &mut StartMachine, count: usize) -> Vec<StartStep> {
    (0..count)
        .map(|_| machine.step(Pad::EMPTY).expect("idle step succeeds"))
        .collect()
}

fn advance_to_intro_offset(condition: StartupCondition, target_offset: u16) -> StartMachine {
    let mut m = StartMachine::new(condition);
    let t_boot = expected_t_boot(condition) as usize;
    step_idle(&mut m, t_boot + 1);
    assert_eq!(m.stage(), StartStage::Intro);
    step_idle(&mut m, usize::from(target_offset - 1));
    m
}

fn advance_to_title_lockout_end(condition: StartupCondition) -> StartMachine {
    let mut m = advance_to_intro_offset(condition, INTRO_SKIP_ACCEPT_OFFSET);
    let skip = m.step(Pad::START).expect("skip accepted");
    assert_eq!(skip.event, StartEvent::IntroSkipped);
    step_idle(&mut m, usize::from(INTRO_SKIP_TRANSITION_FRAMES));
    assert_eq!(m.stage(), StartStage::Title);
    step_idle(&mut m, usize::from(TITLE_LOCKOUT_TICKS));
    assert_eq!(m.stage(), StartStage::Title);
    m
}

fn advance_to_menu(condition: StartupCondition) -> StartMachine {
    let mut m = advance_to_title_lockout_end(condition);
    let confirm = m.step(Pad::START).expect("confirm accepted");
    assert_eq!(confirm.event, StartEvent::TitleConfirmed);
    let trans = step_idle(&mut m, usize::from(TITLE_TO_MENU_FRAMES));
    assert_eq!(trans.last().unwrap().event, StartEvent::MenuEntered);
    assert_eq!(m.stage(), StartStage::Menu);
    m
}

#[test]
fn all_startup_conditions_follow_exact_causal_stage_boundaries_through_selection() {
    let cases = [
        (
            StartupCondition::ValidExisting,
            BOOT_POLLS_VALID_EXISTING,
            18u64,
        ),
        (
            StartupCondition::InitialOrBadHeader,
            BOOT_POLLS_INITIAL_OR_BAD_HEADER,
            47u64,
        ),
        (
            StartupCondition::CorruptedPayload,
            BOOT_POLLS_CORRUPTED_PAYLOAD,
            59u64,
        ),
    ];

    for (condition, boot_polls, t_boot) in cases {
        assert_eq!(condition.boot_polled_ticks(), boot_polls);
        assert_eq!(expected_t_boot(condition), t_boot);

        for target_choice in 0..4u8 {
            let mut m = StartMachine::new(condition);
            assert_eq!(m.startup_condition(), condition);
            assert_eq!(m.stage(), StartStage::PowerOn);
            assert!(m.cursor().is_none());
            assert!(m.selected().is_none());

            // 5 power-on stalls: t = 0..=4.
            let power = step_idle(&mut m, usize::from(POWER_ON_STALL_FRAMES));
            for (i, row) in power.iter().enumerate() {
                assert_eq!(row.sample.host_frame, (i + 1) as u64);
                assert_eq!(row.sample.step, ClockStep::Stall);
                assert_eq!(row.sample.nmi_clock, 0);
                assert_eq!(row.stage, StartStage::PowerOn);
                assert_eq!(row.cursor_sprite_y, None);
            }
            assert_eq!(power[4].event, StartEvent::PowerOnCompleted);
            assert_eq!(power[4].next_stage, StartStage::Boot);

            // Boot polls: t = 5 .. t_boot - 1.
            let boot_rows = step_idle(&mut m, usize::from(boot_polls));
            assert_eq!(boot_rows[0].sample.host_frame, 6);
            assert_eq!(boot_rows[0].sample.nmi_clock, 1);
            assert!(
                boot_rows
                    .iter()
                    .all(|r| r.sample.step == ClockStep::Poll && r.stage == StartStage::Boot)
            );

            // Boot completion stall at t = t_boot.
            let boot_stall = m.step(Pad::EMPTY).unwrap();
            assert_eq!(boot_stall.sample.host_frame, t_boot + 1);
            assert_eq!(boot_stall.sample.step, ClockStep::Stall);
            assert_eq!(boot_stall.stage, StartStage::Boot);
            assert_eq!(boot_stall.next_stage, StartStage::Intro);
            assert_eq!(boot_stall.event, StartEvent::BootCompleted);

            // Intro offset 1..=5: skip ignored at +5.
            step_idle(&mut m, 4);
            let too_early = m.step(Pad::START).unwrap();
            assert_eq!(too_early.sample.host_frame, t_boot + 6);
            assert_eq!(too_early.stage, StartStage::Intro);
            assert_eq!(too_early.next_stage, StartStage::Intro);
            assert_eq!(too_early.event, StartEvent::None);

            // Offset 6 with Start still held does not skip (rising edge required).
            let held_at_6 = m.step(Pad::START).unwrap();
            assert_eq!(held_at_6.next_stage, StartStage::Intro);
            assert_eq!(held_at_6.event, StartEvent::None);

            // Release at offset 7, skip fresh at offset 8 (t1 = t_boot + 8).
            m.step(Pad::EMPTY).unwrap();
            let skip = m.step(Pad::START).unwrap();
            let t1 = t_boot + 8;
            assert_eq!(skip.sample.host_frame, t1 + 1);
            assert_eq!(skip.stage, StartStage::Intro);
            assert_eq!(skip.next_stage, StartStage::IntroToTitle);
            assert_eq!(skip.event, StartEvent::IntroSkipped);

            // IntroToTitle: +1 poll, +2 stall, +3 stall.
            let s1 = m.step(Pad::EMPTY).unwrap();
            let s2 = m.step(Pad::EMPTY).unwrap();
            let s3 = m.step(Pad::EMPTY).unwrap();
            assert_eq!(
                (s1.sample.step, s2.sample.step, s3.sample.step),
                (ClockStep::Poll, ClockStep::Stall, ClockStep::Stall)
            );
            assert_eq!(s3.sample.host_frame, t1 + 4);
            assert_eq!(s3.next_stage, StartStage::Title);
            assert_eq!(s3.event, StartEvent::TitleEntered);

            // Title lockout: 8 polls (t1 + 4 ..= t1 + 11); confirm at t1 + 11 ignored.
            step_idle(&mut m, usize::from(TITLE_LOCKOUT_TICKS) - 1);
            let early_confirm = m.step(Pad::A).unwrap();
            assert_eq!(early_confirm.sample.host_frame, t1 + 12);
            assert_eq!(early_confirm.next_stage, StartStage::Title);
            assert_eq!(early_confirm.event, StartEvent::None);

            // Release at t1 + 12, confirm fresh at t2 = t1 + 13.
            m.step(Pad::EMPTY).unwrap();
            let confirm = m.step(Pad::A).unwrap();
            let t2 = t1 + 13;
            assert_eq!(confirm.sample.host_frame, t2 + 1);
            assert_eq!(confirm.next_stage, StartStage::TitleToMenu);
            assert_eq!(confirm.event, StartEvent::TitleConfirmed);

            // TitleToMenu: 131 frames, stalls ONLY at +122 and +124, sprite Y at +131.
            let trans = step_idle(&mut m, usize::from(TITLE_TO_MENU_FRAMES));
            for (idx, row) in trans.iter().enumerate() {
                let offset = (idx + 1) as u8;
                let expected_step = if TITLE_TO_MENU_STALL_OFFSETS.contains(&offset) {
                    ClockStep::Stall
                } else {
                    ClockStep::Poll
                };
                assert_eq!(row.sample.step, expected_step, "offset={offset}");
                if offset < TITLE_TO_MENU_FRAMES {
                    assert_eq!(row.cursor_sprite_y, None);
                    assert_eq!(row.next_stage, StartStage::TitleToMenu);
                } else {
                    assert_eq!(row.sample.host_frame, t2 + 132);
                    assert_eq!(row.cursor_sprite_y, Some(CURSOR_SPRITE_Y_BASE));
                    assert_eq!(row.next_stage, StartStage::Menu);
                    assert_eq!(row.event, StartEvent::MenuEntered);
                }
            }

            // T_menu = t2 + 132 (host_frame = t2 + 133): navigate and select target_choice.
            for step_idx in 0..target_choice {
                let mv = m.step(Pad::DOWN).unwrap();
                if step_idx == 0 {
                    assert_eq!(mv.sample.host_frame, t2 + 133);
                }
                assert_eq!(
                    mv.event,
                    StartEvent::Menu(CursorEvent::Moved {
                        index: step_idx + 1,
                        repeated: false,
                    })
                );
                assert_eq!(mv.cursor_sprite_y, Some(0x50 + 0x10 * (step_idx + 1)));
                m.step(Pad::EMPTY).unwrap();
            }

            let exit = m.step(Pad::A).unwrap();
            assert_eq!(
                exit.event,
                StartEvent::Menu(CursorEvent::Exited {
                    selected: target_choice
                })
            );
            assert_eq!(
                exit.next_stage,
                StartStage::Selected {
                    selected: target_choice
                }
            );
            assert_eq!(exit.cursor_sprite_y, Some(CURSOR_SPRITE_Y_HIDDEN));
            assert_eq!(m.selected(), Some(target_choice));

            // Post-selection step errors without mutation.
            let frozen = m;
            assert_eq!(
                m.step(Pad::EMPTY).unwrap_err(),
                StartError::AlreadySelected {
                    selected: target_choice
                }
            );
            assert_eq!(m, frozen);

            // Reset restores clean power-on state.
            m.reset(condition);
            assert_eq!(m, StartMachine::new(condition));
        }
    }
}

#[test]
fn valid_existing_boot_guard_allows_quiet_or_single_pulse_and_rejects_excess() {
    // 1 single-frame pulse at any boot poll t = 5..=17 succeeds with T_boot = 18.
    for pulse_idx in 0..usize::from(BOOT_POLLS_VALID_EXISTING) {
        let mut m = StartMachine::new(StartupCondition::ValidExisting);
        // Input solely during PowerOn stalls (t = 0..=4) is unobserved and does not consume the pulse.
        for _ in 0..POWER_ON_STALL_FRAMES {
            m.step(Pad::START).unwrap();
        }
        for poll_idx in 0..usize::from(BOOT_POLLS_VALID_EXISTING) {
            let pad = if poll_idx == pulse_idx {
                Pad::A | Pad::DOWN
            } else {
                Pad::EMPTY
            };
            let step = m.step(pad).unwrap();
            assert_eq!(step.sample.step, ClockStep::Poll);
        }
        // Input during the T_boot = 18 completion stall is unobserved and allowed.
        let done = m.step(Pad::B).unwrap();
        assert_eq!(done.sample.host_frame, 19);
        assert_eq!(done.sample.step, ClockStep::Stall);
        assert_eq!(done.event, StartEvent::BootCompleted);
    }

    // Sustained constant hold across all 13 boot polls succeeds and stays pre-held into Intro.
    let mut m = StartMachine::new(StartupCondition::ValidExisting);
    step_idle(&mut m, usize::from(POWER_ON_STALL_FRAMES));
    for _ in 0..BOOT_POLLS_VALID_EXISTING {
        m.step(Pad::START).unwrap();
    }
    assert_eq!(m.step(Pad::START).unwrap().event, StartEvent::BootCompleted);
    for _ in 0..INTRO_SKIP_ACCEPT_OFFSET {
        let r = m.step(Pad::START).unwrap();
        assert_eq!(r.next_stage, StartStage::Intro);
    }

    // Negative cases: 2 pulses, extreme-end 2 pulses, chord add, chord drop, immediate switch.
    let bad_sequences: &[&[(usize, Pad)]] = &[
        &[(0, Pad::START), (2, Pad::START)],
        &[(0, Pad::A), (12, Pad::B)],
        &[(3, Pad::A), (4, Pad::A | Pad::B)],
        &[(3, Pad::A | Pad::B), (4, Pad::A)],
        &[(3, Pad::A), (4, Pad::B)],
    ];

    for &seq in bad_sequences {
        let mut m = StartMachine::new(StartupCondition::ValidExisting);
        step_idle(&mut m, usize::from(POWER_ON_STALL_FRAMES));
        let fail_idx = seq[1].0;
        let fail_pad = seq[1].1;
        for poll_idx in 0..=fail_idx {
            let pad = seq
                .iter()
                .find(|&&(i, _)| i == poll_idx)
                .map_or(Pad::EMPTY, |&(_, p)| p);
            if poll_idx < fail_idx {
                m.step(pad).expect("first pulse valid");
            } else {
                let before = m;
                assert_eq!(
                    m.step(pad).unwrap_err(),
                    StartError::ValidBootInputWindowExceeded { pad: fail_pad }
                );
                assert_eq!(m, before, "failed boot guard must not mutate state");
                // Recovering with quiet pad after rejected step still reaches T_boot = 18.
                let remaining = usize::from(BOOT_POLLS_VALID_EXISTING) - poll_idx;
                step_idle(&mut m, remaining);
                assert_eq!(m.step(Pad::EMPTY).unwrap().event, StartEvent::BootCompleted);
            }
        }
    }
}

#[test]
fn initial_and_corrupted_boot_are_invariant_under_heavy_boot_churn() {
    let churn_a = Pad::A | Pad::B | Pad::SELECT | Pad::START | Pad::UP | Pad::LEFT;
    let churn_b = Pad::DOWN | Pad::RIGHT;

    for condition in [
        StartupCondition::InitialOrBadHeader,
        StartupCondition::CorruptedPayload,
    ] {
        let mut m = StartMachine::new(condition);
        step_idle(&mut m, usize::from(POWER_ON_STALL_FRAMES));
        let polls = usize::from(condition.boot_polled_ticks());
        for i in 0..polls {
            let pad = if i % 2 == 0 { churn_a } else { churn_b };
            let row = m.step(pad).unwrap();
            assert_eq!(row.sample.step, ClockStep::Poll);
            assert_eq!(row.stage, StartStage::Boot);
        }
        let done = m.step(Pad::EMPTY).unwrap();
        assert_eq!(done.sample.host_frame, expected_t_boot(condition) + 1);
        assert_eq!(done.sample.step, ClockStep::Stall);
        assert_eq!(done.event, StartEvent::BootCompleted);
    }
}

#[test]
fn intro_natural_stalls_demo_boundary_and_skip_suppression_match_all_conditions() {
    for condition in [
        StartupCondition::ValidExisting,
        StartupCondition::InitialOrBadHeader,
        StartupCondition::CorruptedPayload,
    ] {
        // Walk every supported intro frame (1..=1878) and verify exact natural stalls.
        let mut m = advance_to_intro_offset(condition, 1);
        let mut observed_stall_offsets = Vec::new();
        for offset in 1..INTRO_DEMO_ENTRY_OFFSET {
            // Inject Start ONLY on natural stalls to verify stalls ignore input.
            let pad = if INTRO_NATURAL_STALL_OFFSETS.contains(&offset) {
                Pad::START
            } else {
                Pad::EMPTY
            };
            let row = m.step(pad).unwrap();
            assert_eq!(row.stage, StartStage::Intro);
            assert_eq!(row.next_stage, StartStage::Intro);
            assert_eq!(row.event, StartEvent::None);
            if row.sample.step == ClockStep::Stall {
                observed_stall_offsets.push(offset);
            }
        }
        assert_eq!(observed_stall_offsets, INTRO_NATURAL_STALL_OFFSETS);

        // Offset 1879 enters unmodeled demo/attract mode and fails explicitly without mutation.
        let before = m;
        assert_eq!(
            m.step(Pad::EMPTY).unwrap_err(),
            StartError::DemoModeUnsupported
        );
        assert_eq!(m, before);
        assert_eq!(
            m.step(Pad::START).unwrap_err(),
            StartError::DemoModeUnsupported
        );
        assert_eq!(m, before);

        // Skipping on exact last pre-demo frame (1878) or right before natural stalls
        // suppresses scheduled stalls and runs the 1-poll + 2-stall skip transition.
        for skip_offset in [513u16, 849, 1749, INTRO_DEMO_ENTRY_OFFSET - 1] {
            let mut m = advance_to_intro_offset(condition, skip_offset);
            let skip = m.step(Pad::START).unwrap();
            assert_eq!(skip.event, StartEvent::IntroSkipped);
            assert_eq!(skip.next_stage, StartStage::IntroToTitle);
            let s1 = m.step(Pad::EMPTY).unwrap();
            let s2 = m.step(Pad::EMPTY).unwrap();
            let s3 = m.step(Pad::EMPTY).unwrap();
            assert_eq!(
                (s1.sample.step, s2.sample.step, s3.sample.step),
                (ClockStep::Poll, ClockStep::Stall, ClockStep::Stall)
            );
            assert_eq!(s3.event, StartEvent::TitleEntered);
        }
    }
}

#[test]
fn intro_skip_exhaustive_over_all_144_valid_masks_and_edge_rules() {
    let skip_mask = Pad::A | Pad::B | Pad::SELECT | Pad::START;
    let valid = all_valid_pads();
    assert_eq!(valid.len(), 144);

    // Offset 5: no valid mask skips.
    for &pad in &valid {
        let mut m = advance_to_intro_offset(StartupCondition::InitialOrBadHeader, 5);
        let row = m.step(pad).unwrap();
        assert_eq!(row.event, StartEvent::None, "offset=5 pad={pad}");
        assert_eq!(row.next_stage, StartStage::Intro);
    }

    // Offset 6: skips iff rising edge intersects A|B|Select|Start.
    for &pad in &valid {
        let mut m = advance_to_intro_offset(StartupCondition::InitialOrBadHeader, 6);
        let row = m.step(pad).unwrap();
        if pad.intersects(skip_mask) {
            assert_eq!(row.event, StartEvent::IntroSkipped, "pad={pad}");
            assert_eq!(row.next_stage, StartStage::IntroToTitle);
        } else {
            assert_eq!(row.event, StartEvent::None, "pad={pad}");
            assert_eq!(row.next_stage, StartStage::Intro);
        }
    }

    // Pre-held A across offset 5->6 does not skip, while adding fresh B at offset 6 skips.
    let mut m = advance_to_intro_offset(StartupCondition::InitialOrBadHeader, 5);
    m.step(Pad::A).unwrap();
    assert_eq!(m.step(Pad::A).unwrap().event, StartEvent::None);
    assert_eq!(
        m.step(Pad::A | Pad::B).unwrap().event,
        StartEvent::IntroSkipped
    );
}

#[test]
fn title_exhaustive_over_all_144_valid_masks_branch_guard_lockout_and_long_idle() {
    let confirm_mask = Pad::A | Pad::START;
    let alt_branch = Pad::B | Pad::LEFT;
    let valid = all_valid_pads();

    // Last lockout tick (t1 + 11): no valid mask confirms or errors (including B|Left).
    for &pad in &valid {
        let mut m = advance_to_intro_offset(
            StartupCondition::InitialOrBadHeader,
            INTRO_SKIP_ACCEPT_OFFSET,
        );
        m.step(Pad::START).unwrap();
        step_idle(&mut m, usize::from(INTRO_SKIP_TRANSITION_FRAMES));
        step_idle(&mut m, usize::from(TITLE_LOCKOUT_TICKS) - 1);
        let row = m.step(pad).unwrap();
        assert_eq!(row.event, StartEvent::None, "lockout pad={pad}");
        assert_eq!(row.next_stage, StartStage::Title);
    }

    // First active title tick (t1 + 12) from neutral: exact classification of all 144 masks.
    for &pad in &valid {
        let mut m = advance_to_title_lockout_end(StartupCondition::InitialOrBadHeader);
        if pad.intersects(confirm_mask) {
            let row = m.step(pad).unwrap();
            assert_eq!(row.event, StartEvent::TitleConfirmed, "pad={pad}");
            assert_eq!(row.next_stage, StartStage::TitleToMenu);
        } else if pad == alt_branch {
            let before = m;
            assert_eq!(m.step(pad).unwrap_err(), StartError::UnsupportedTitleBranch);
            assert_eq!(m, before);
        } else {
            let row = m.step(pad).unwrap();
            assert_eq!(row.event, StartEvent::None, "pad={pad}");
            assert_eq!(row.next_stage, StartStage::Title);
        }
    }

    // Pre-held B|Left across lockout into active tick errors without mutation.
    let mut m = advance_to_intro_offset(
        StartupCondition::InitialOrBadHeader,
        INTRO_SKIP_ACCEPT_OFFSET,
    );
    m.step(Pad::START).unwrap();
    step_idle(&mut m, usize::from(INTRO_SKIP_TRANSITION_FRAMES));
    for _ in 0..TITLE_LOCKOUT_TICKS {
        m.step(alt_branch).unwrap();
    }
    let before = m;
    assert_eq!(
        m.step(alt_branch).unwrap_err(),
        StartError::UnsupportedTitleBranch
    );
    assert_eq!(m, before);

    // A single new button can complete the exact held chord.
    for pre in [Pad::B, Pad::LEFT] {
        let mut m = advance_to_title_lockout_end(StartupCondition::InitialOrBadHeader);
        m.step(pre).unwrap();
        let before = m;
        assert_eq!(m.step(alt_branch), Err(StartError::UnsupportedTitleBranch));
        assert_eq!(m, before);
    }

    // Both buttons can rise while another button is still held. In
    // particular, a held confirm button doesn't confirm again either.
    for pre in valid.iter().copied().filter(|&pad| {
        pad != Pad::EMPTY && !pad.intersects(alt_branch) && !(pad | alt_branch).has_opposite_dpad()
    }) {
        let mut m = advance_to_intro_offset(
            StartupCondition::InitialOrBadHeader,
            INTRO_SKIP_ACCEPT_OFFSET,
        );
        m.step(Pad::START).unwrap();
        step_idle(&mut m, usize::from(INTRO_SKIP_TRANSITION_FRAMES));
        step_idle(&mut m, usize::from(TITLE_LOCKOUT_TICKS) - 1);
        m.step(pre).unwrap();
        let row = m.step(pre | alt_branch).unwrap();
        assert_eq!(row.sample.pressed, alt_branch, "held={pre}");
        assert_eq!(row.event, StartEvent::None, "held={pre}");
        assert_eq!(row.next_stage, StartStage::Title);
    }

    // Release solely during IntroToTitle stalls (t1+2..=t1+3) is unobserved -> no confirm.
    let mut m = advance_to_intro_offset(
        StartupCondition::InitialOrBadHeader,
        INTRO_SKIP_ACCEPT_OFFSET,
    );
    m.step(Pad::START).unwrap();
    m.step(Pad::START).unwrap(); // t1 + 1 poll
    m.step(Pad::EMPTY).unwrap(); // t1 + 2 stall (unobserved release)
    m.step(Pad::EMPTY).unwrap(); // t1 + 3 stall (unobserved release)
    for _ in 0..=TITLE_LOCKOUT_TICKS {
        let row = m.step(Pad::START).unwrap();
        assert_eq!(row.sample.pressed, Pad::EMPTY);
        assert_eq!(row.next_stage, StartStage::Title);
    }

    // Long idle (3,500 frames) has no timeout or counter overflow and still enters menu at +132.
    let mut m = advance_to_title_lockout_end(StartupCondition::InitialOrBadHeader);
    step_idle(&mut m, 3500);
    let confirm = m.step(Pad::START).unwrap();
    let t2_host = confirm.sample.host_frame;
    assert_eq!(confirm.event, StartEvent::TitleConfirmed);
    step_idle(&mut m, usize::from(TITLE_TO_MENU_FRAMES));
    let first_menu = m.step(Pad::A).unwrap();
    assert_eq!(first_menu.sample.host_frame, t2_host + 132);
    assert_eq!(
        first_menu.event,
        StartEvent::Menu(CursorEvent::Exited { selected: 0 })
    );
}

#[test]
fn title_to_menu_churn_and_exact_t_menu_cursor_handoff() {
    // Button churn (including B|Left, A, Start, Down) during TitleToMenu +1..=+130 is harmless.
    let mut m = advance_to_title_lockout_end(StartupCondition::InitialOrBadHeader);
    m.step(Pad::A).unwrap();
    let churn = [
        Pad::B | Pad::LEFT,
        Pad::A,
        Pad::START,
        Pad::DOWN,
        Pad::EMPTY,
    ];
    for i in 0..usize::from(TITLE_TO_MENU_FRAMES) - 1 {
        let r = m.step(churn[i % churn.len()]).unwrap();
        assert_eq!(r.stage, StartStage::TitleToMenu);
        assert_eq!(r.next_stage, StartStage::TitleToMenu);
        assert_eq!(r.cursor_sprite_y, None);
    }
    // Single-tick Down or A at +131 (T_menu - 1) is inactive while sprite Y becomes 0x50.
    let mut m_down = m;
    let last_down = m_down.step(Pad::DOWN).unwrap();
    assert_eq!(last_down.event, StartEvent::MenuEntered);
    assert_eq!(last_down.cursor_sprite_y, Some(CURSOR_SPRITE_Y_BASE));
    let first_empty = m_down.step(Pad::EMPTY).unwrap();
    assert_eq!(first_empty.event, StartEvent::Menu(CursorEvent::Unchanged));
    assert_eq!(m_down.cursor().unwrap().index(), 0);

    let mut m_a = m;
    m_a.step(Pad::A).unwrap();
    let after_a = m_a.step(Pad::EMPTY).unwrap();
    assert_eq!(after_a.event, StartEvent::Menu(CursorEvent::Unchanged));
    assert!(m_a.selected().is_none());

    // Pre-held A across T_menu does not exit.
    let mut m_held_a = m;
    m_held_a.step(Pad::A).unwrap();
    let held_a_menu = m_held_a.step(Pad::A).unwrap();
    assert_eq!(held_a_menu.event, StartEvent::Menu(CursorEvent::Unchanged));
    assert!(m_held_a.selected().is_none());

    // Pre-held Down across T_menu steps immediately at T_menu and repeats at +20 and +8.
    let mut m_held_down = m;
    m_held_down.step(Pad::DOWN).unwrap();
    let entry = m_held_down.step(Pad::DOWN).unwrap();
    assert_eq!(entry.sample.pressed, Pad::EMPTY);
    assert_eq!(
        entry.event,
        StartEvent::Menu(CursorEvent::Moved {
            index: 1,
            repeated: false,
        })
    );
    for _ in 0..usize::from(REPEAT_INITIAL_TICKS) - 1 {
        assert_eq!(
            m_held_down.step(Pad::DOWN).unwrap().event,
            StartEvent::Menu(CursorEvent::Unchanged)
        );
    }
    assert_eq!(
        m_held_down.step(Pad::DOWN).unwrap().event,
        StartEvent::Menu(CursorEvent::Moved {
            index: 2,
            repeated: true,
        })
    );
    for _ in 0..usize::from(REPEAT_INTERVAL_TICKS) - 1 {
        m_held_down.step(Pad::DOWN).unwrap();
    }
    assert_eq!(
        m_held_down.step(Pad::DOWN | Pad::A).unwrap().event,
        StartEvent::Menu(CursorEvent::Exited { selected: 3 })
    );
}

#[test]
fn impossible_dpad_and_already_selected_errors_never_mutate_any_stage() {
    let invalid = all_invalid_pads();
    assert_eq!(invalid.len(), 112);

    let mut stages = vec![
        StartMachine::new(StartupCondition::ValidExisting), // PowerOn
        {
            let mut m = StartMachine::new(StartupCondition::ValidExisting);
            step_idle(&mut m, usize::from(POWER_ON_STALL_FRAMES));
            m // Boot
        },
        advance_to_intro_offset(StartupCondition::ValidExisting, INTRO_SKIP_ACCEPT_OFFSET),
        {
            let mut m =
                advance_to_intro_offset(StartupCondition::ValidExisting, INTRO_SKIP_ACCEPT_OFFSET);
            m.step(Pad::START).unwrap();
            m // IntroToTitle
        },
        advance_to_title_lockout_end(StartupCondition::ValidExisting),
        {
            let mut m = advance_to_title_lockout_end(StartupCondition::ValidExisting);
            m.step(Pad::START).unwrap();
            m // TitleToMenu
        },
        advance_to_menu(StartupCondition::ValidExisting),
    ];

    for machine in &mut stages {
        let before = *machine;
        for &bad in &invalid {
            assert_eq!(
                machine.step(bad).unwrap_err(),
                StartError::ImpossibleDpad(bad)
            );
            assert_eq!(*machine, before);
        }
    }

    // After selection, AlreadySelected takes precedence over ImpossibleDpad.
    let mut exited = advance_to_menu(StartupCondition::InitialOrBadHeader);
    exited.step(Pad::A | Pad::UP).unwrap();
    let before = exited;
    assert_eq!(
        exited.step(Pad::UP | Pad::DOWN).unwrap_err(),
        StartError::AlreadySelected { selected: 3 }
    );
    assert_eq!(exited, before);
}

#[test]
fn matches_standalone_pad_clock_and_four_choice_cursor_step_for_step() {
    let mut machine = StartMachine::new(StartupCondition::CorruptedPayload);
    let mut clock = PadClock::new();
    let mut cursor = FourChoiceCursor::new();

    // Synthetic input sequence through boot churn, intro skip, title confirm, menu nav, exit.
    let mut inputs = vec![Pad::EMPTY; 400];
    inputs[10] = Pad::LEFT;
    inputs[11] = Pad::RIGHT;
    inputs[65] = Pad::SELECT; // Intro skip at T_boot(59) + 6 = 65
    inputs[77] = Pad::B | Pad::LEFT | Pad::A; // Title confirm at 65 + 12 = 77
    // T_menu = 77 + 132 = 209
    inputs[209] = Pad::DOWN;
    inputs[211] = Pad::DOWN | Pad::LEFT;
    inputs[213] = Pad::UP;
    inputs[215] = Pad::A | Pad::DOWN; // 1 -> 2, exit

    let mut exited = false;
    for &pad in &inputs {
        if exited {
            break;
        }
        let row = machine.step(pad).expect("valid trace");
        let ref_sample = clock.step(pad, row.sample.step);
        assert_eq!(row.sample, ref_sample);
        assert_eq!(*machine.clock(), clock);

        if row.stage == StartStage::Menu {
            let ref_ev = cursor.step(ref_sample).expect("valid cursor step");
            assert_eq!(row.event, StartEvent::Menu(ref_ev));
            assert_eq!(machine.cursor(), Some(&cursor));
            assert_eq!(row.cursor_sprite_y, Some(cursor.sprite_y()));
            if matches!(ref_ev, CursorEvent::Exited { .. }) {
                exited = true;
            }
        }
    }
    assert!(exited);
    assert_eq!(machine.selected(), Some(2));
}
// The absolute frames here come from a separate controller-latch trace.
// Keep them independent of the transition durations used by StartMachine.
#[test]
fn startup_matches_independent_poll_and_menu_checkpoints() {
    let mut machine = StartMachine::new(StartupCondition::InitialOrBadHeader);
    let mut tick = 0u8;
    let mut last_held = Pad::EMPTY;
    let mut last_pressed = Pad::EMPTY;
    for frame in 0..430 {
        let input = match frame {
            4 | 47 | 121 | 362 | 364 => Pad::RIGHT, // pulses wholly inside stalls
            55 | 56 | 58 | 410..=412 | 414 => Pad::UP,
            59 => Pad::UP | Pad::LEFT,
            60 => Pad::LEFT,
            61 | 62 => Pad::DOWN | Pad::RIGHT,
            119 | 240 => Pad::START,
            400 | 402 | 404 | 406 => Pad::DOWN,
            _ => Pad::EMPTY,
        };
        let observed = machine.step(input).unwrap();
        let stalled = matches!(frame, 0..=4 | 47 | 121 | 122 | 362 | 364);
        if !stalled {
            tick = tick.wrapping_add(1);
            last_pressed = input & !last_held;
            last_held = input;
        }
        let sample = observed.sample;
        assert_eq!(sample.step == ClockStep::Stall, stalled, "frame {frame}");
        assert_eq!(
            (sample.nmi_clock, sample.held, sample.pressed),
            (tick, last_held, last_pressed),
            "frame {frame}"
        );
        let y = match frame {
            0..=370 => None,
            371..=399 | 406..=409 => Some(0x50),
            400..=401 => Some(0x60),
            402..=403 | 414..=429 => Some(0x70),
            404..=405 | 410..=413 => Some(0x80),
            _ => unreachable!(),
        };
        assert_eq!(observed.cursor_sprite_y, y, "frame {frame}");
        assert_eq!(
            observed.stage == StartStage::Menu,
            frame >= 372,
            "frame {frame}"
        );
    }
    assert_eq!(machine.cursor().unwrap().index(), 2);
}

#[test]
fn idle_intro_ignores_buttons_during_each_load() {
    let mut machine = StartMachine::new(StartupCondition::InitialOrBadHeader);
    let mut stalls = Vec::new();
    for frame in 0..1926 {
        let input = match frame {
            561 | 895 | 897 | 1652 | 1797 | 1798 => Pad::START,
            _ => Pad::EMPTY,
        };
        let step = machine.step(input).unwrap();
        if step.sample.step == ClockStep::Stall {
            stalls.push(frame);
        }
        assert_ne!(step.event, StartEvent::IntroSkipped);
    }
    assert_eq!(stalls, [0, 1, 2, 3, 4, 47, 561, 895, 897, 1652, 1797, 1798]);
    let before = machine;
    assert_eq!(
        machine.step(Pad::EMPTY),
        Err(StartError::DemoModeUnsupported)
    );
    assert_eq!(machine, before);
}
