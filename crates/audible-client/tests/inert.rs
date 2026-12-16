//! GPU-free integration checks for `audible-client`.
//!
//! Exercises all `StartupCondition` variants, synthetic `SaveClassifier` paths,
//! ordinary keyboard stepping through `KeyboardEdgeFeeder` + `FixedUpdate` +
//! `StartMachine`, headless `configure_headless_app_with` (`backends: None`),
//! synthetic RGB24 telemetry probe encode/decode/diff, `audible-verify`
//! `Observation` parity, typed errors, the shared diagnostic scenario runner,
//! and independent negative controls for wrong bindings, stalls, cursor
//! mutations, observation mismatches, and adapter receipts.

use std::num::NonZeroU32;
use std::time::Duration;

use audible_client::probe::{
    PROBE_HEIGHT, PROBE_RGB_LEN, PROBE_WIDTH, ProbeStepKind, decode_probe, encode_ppm, probe_size,
    verify_probe_observation, verify_rgb24_exact,
};
use audible_client::scenario::{
    DiagnosticMode, DiagnosticOptions, drive_to_menu, run_diagnostic, synthetic_classifier,
    synthetic_save,
};
use audible_client::{
    ClientError, InertStartupHost, KeyBindings, ProbeSurface, StartupDriver, StartupHostState,
    install_probe_display, install_startup_clock, read_startup_clock,
};
use audible_core::{
    BOOT_POLLS_CORRUPTED_PAYLOAD, BOOT_POLLS_INITIAL_OR_BAD_HEADER, BOOT_POLLS_VALID_EXISTING,
    CHOICE_COUNT, CURSOR_SPRITE_Y_BASE, CURSOR_SPRITE_Y_HIDDEN, CURSOR_SPRITE_Y_STEP, ClockStep,
    CursorEvent, INTRO_DEMO_ENTRY_OFFSET, INTRO_SKIP_ACCEPT_OFFSET, INTRO_SKIP_TRANSITION_FRAMES,
    POWER_ON_STALL_FRAMES, Pad, REPEAT_INITIAL_TICKS, REPEAT_INTERVAL_TICKS, SAVE_HEADER_RANGE,
    SAVE_RAM_LEN, SaveError, StartError, StartEvent, StartStage, StartupCondition,
    TITLE_LOCKOUT_TICKS,
};
use audible_verify::{CursorObservation, Mismatch, Observation};
use bevy::ecs::message::{MessageReader, Messages};
use bevy::input::ButtonState;
use bevy::input::keyboard::KeyboardInput;
use bevy::prelude::*;
use bevy::render::RenderPlugin;
use bevy::render::settings::WgpuSettings;
use bevy::time::TimeUpdateStrategy;
use kit_bevy_host::{
    AdapterBackend, AdapterDeviceType, AdapterPolicy, AdapterReceipt, DEFAULT_FIXED_HZ,
    DEFAULT_TIMEOUT, DisplayOutputTarget, HeadlessConfig, HostError, KeyboardEdgeFeeder,
    clear_rgba8_image, configure_headless_app_with, upload_rgb24_to_rgba8_image,
};

fn inert_host(condition: StartupCondition, bindings: KeyBindings) -> InertStartupHost {
    InertStartupHost::new(StartupHostState::new(condition, bindings).expect("valid bindings"))
}

fn step_neutral(host: &mut impl StartupDriver, frames: usize) {
    for _ in 0..frames {
        host.step_keys(&[]).expect("neutral step");
    }
}

#[test]
fn all_startup_conditions_and_synthetic_save_classifier_timing() {
    let classifier = synthetic_classifier();
    let valid_save = synthetic_save(StartupCondition::ValidExisting).expect("valid synthetic save");
    let corrupted_save =
        synthetic_save(StartupCondition::CorruptedPayload).expect("corrupted synthetic save");

    let mut bad_header_save = valid_save;
    bad_header_save[SAVE_HEADER_RANGE.start] ^= 0xFF;

    let cases = [
        (
            None,
            StartupCondition::InitialOrBadHeader,
            BOOT_POLLS_INITIAL_OR_BAD_HEADER,
            197u64,
            187u64,
        ),
        (
            Some(bad_header_save.as_slice()),
            StartupCondition::InitialOrBadHeader,
            BOOT_POLLS_INITIAL_OR_BAD_HEADER,
            197u64,
            187u64,
        ),
        (
            Some(corrupted_save.as_slice()),
            StartupCondition::CorruptedPayload,
            BOOT_POLLS_CORRUPTED_PAYLOAD,
            209u64,
            199u64,
        ),
        (
            Some(valid_save.as_slice()),
            StartupCondition::ValidExisting,
            BOOT_POLLS_VALID_EXISTING,
            168u64,
            158u64,
        ),
    ];

    for (save, expected_cond, expected_boot_polls, expected_frames, expected_polls) in cases {
        let state = StartupHostState::from_save(save, &classifier, KeyBindings::default())
            .expect("classify synthetic save");
        let mut host = InertStartupHost::new(state);
        assert_eq!(host.state().machine().startup_condition(), expected_cond);
        assert_eq!(
            host.state()
                .machine()
                .startup_condition()
                .boot_polled_ticks(),
            expected_boot_polls
        );

        let entered = drive_to_menu(&mut host, |_, _| Ok(())).expect("drive to menu");
        assert_eq!(entered.sample.host_frame, expected_frames);
        assert_eq!(entered.sample.polled_ticks, expected_polls);
        assert_eq!(entered.sample.nmi_clock, expected_polls as u8);
        assert_eq!(entered.cursor_sprite_y, Some(CURSOR_SPRITE_Y_BASE));

        let (_, decoded) = host.verify_probe().expect("verify menu-entry probe");
        assert_eq!(decoded.condition, expected_cond);
        assert_eq!(decoded.stage, StartStage::Menu);
        assert_eq!(decoded.step_kind, ProbeStepKind::Poll);
        assert_eq!(decoded.active_lane, Some(0));
        assert_eq!(decoded.selected_lane, None);
        assert_eq!(
            decoded
                .observation
                .first_mismatch(host.state().observation()),
            None
        );
    }

    // Wrong save length fails closed with typed SaveError::InvalidLength.
    let err = StartupHostState::from_save(Some(&[0u8; 64]), &classifier, KeyBindings::default())
        .unwrap_err();
    assert_eq!(
        err,
        ClientError::Save(SaveError::InvalidLength {
            actual: 64,
            expected: SAVE_RAM_LEN,
        })
    );
}

#[test]
fn ordinary_keyboard_through_fixed_update_reaches_menu_repeat_and_exit() {
    let bindings = KeyBindings::default();
    let mut host = inert_host(StartupCondition::ValidExisting, bindings);

    // Pre-tick probe and zero-step Update invariance.
    let (pre_probe, pre_decoded) = host.verify_probe().expect("verify pre-tick probe");
    assert_eq!(pre_decoded.step_kind, ProbeStepKind::PreTick);
    assert_eq!(pre_decoded.stage, StartStage::PowerOn);
    assert_eq!(pre_decoded.host_frame_low16, 0);
    assert_eq!(pre_decoded.observation.cursor, None);
    assert_eq!(pre_decoded.active_lane, None);

    host.app_mut().update();
    host.app_mut().update();
    assert_eq!(host.state().update_passes(), 2);
    assert_eq!(
        read_startup_clock(host.app().world()),
        (0, 0, Duration::ZERO)
    );
    verify_rgb24_exact(&pre_probe, &host.state().render_probe())
        .expect("zero-step updates must not alter pre-tick probe");

    drive_to_menu(&mut host, |_, _| Ok(())).expect("drive to menu");

    // Down tap moves 0 -> 1 with initial repeat countdown 20.
    let move1 = host.step_keys(&[bindings.down]).expect("menu down");
    assert_eq!(
        move1.event,
        StartEvent::Menu(CursorEvent::Moved {
            index: 1,
            repeated: false,
        })
    );
    assert_eq!(
        host.state().observation().cursor,
        Some(CursorObservation::Active {
            index: 1,
            repeat_timer: REPEAT_INITIAL_TICKS,
            sprite_y: CURSOR_SPRITE_Y_BASE + CURSOR_SPRITE_Y_STEP,
        })
    );

    // Hold Down for 19 ticks (Unchanged), then 20th tick repeats 1 -> 2.
    for _ in 0..(REPEAT_INITIAL_TICKS - 1) {
        let hold = host.step_keys(&[bindings.down]).expect("hold countdown");
        assert_eq!(hold.event, StartEvent::Menu(CursorEvent::Unchanged));
    }
    let repeat1 = host.step_keys(&[bindings.down]).expect("first repeat");
    assert_eq!(
        repeat1.event,
        StartEvent::Menu(CursorEvent::Moved {
            index: 2,
            repeated: true,
        })
    );

    // Hold Down 8 more ticks -> repeats 2 -> 3.
    for _ in 0..(REPEAT_INTERVAL_TICKS - 1) {
        assert_eq!(
            host.step_keys(&[bindings.down]).unwrap().event,
            StartEvent::Menu(CursorEvent::Unchanged)
        );
    }
    let repeat2 = host.step_keys(&[bindings.down]).expect("second repeat");
    assert_eq!(
        repeat2.event,
        StartEvent::Menu(CursorEvent::Moved {
            index: 3,
            repeated: true,
        })
    );

    // Release, tap Up (3 -> 2), release, then Down | A moves 2 -> 3 and exits.
    host.step_keys(&[]).expect("release down");
    let up = host.step_keys(&[bindings.up]).expect("tap up");
    assert_eq!(
        up.event,
        StartEvent::Menu(CursorEvent::Moved {
            index: 2,
            repeated: false,
        })
    );
    host.step_keys(&[]).expect("release up");

    let exit = host
        .step_keys(&[bindings.down, bindings.a])
        .expect("down + A exit");
    assert_eq!(
        exit.event,
        StartEvent::Menu(CursorEvent::Exited { selected: 3 })
    );
    assert_eq!(exit.next_stage, StartStage::Selected { selected: 3 });
    assert_eq!(exit.cursor_sprite_y, Some(CURSOR_SPRITE_Y_HIDDEN));
    assert_eq!(
        host.state().observation().cursor,
        Some(CursorObservation::Exited {
            sprite_y: CURSOR_SPRITE_Y_HIDDEN,
        })
    );

    let (_, exit_decoded) = host.verify_probe().expect("verify exit probe");
    assert_eq!(exit_decoded.stage, StartStage::Selected { selected: 3 });
    assert_eq!(exit_decoded.active_lane, None);
    assert_eq!(exit_decoded.selected_lane, Some(3));
    assert_eq!(
        exit_decoded.observation.cursor,
        Some(CursorObservation::Exited {
            sprite_y: CURSOR_SPRITE_Y_HIDDEN,
        })
    );
}

#[test]
fn first_input_without_prior_update_preserves_keyboard_messages_for_update() {
    #[derive(Resource, Default)]
    struct SeenMessages {
        fixed: Vec<(KeyCode, ButtonState)>,
        update: Vec<(KeyCode, ButtonState)>,
    }

    fn read_fixed(mut reader: MessageReader<KeyboardInput>, mut seen: ResMut<SeenMessages>) {
        seen.fixed
            .extend(reader.read().map(|msg| (msg.key_code, msg.state)));
    }

    fn read_update(mut reader: MessageReader<KeyboardInput>, mut seen: ResMut<SeenMessages>) {
        seen.update
            .extend(reader.read().map(|msg| (msg.key_code, msg.state)));
    }

    let mut host = inert_host(StartupCondition::InitialOrBadHeader, KeyBindings::default());
    host.app_mut()
        .init_resource::<SeenMessages>()
        .add_systems(FixedUpdate, read_fixed)
        .add_systems(Update, read_update);

    assert_eq!(host.state().update_passes(), 0);
    let step = host.step_keys(&[KeyCode::Enter]).expect("first step");
    assert_eq!(step.sample.host_frame, 1);
    assert_eq!(step.sample.step, ClockStep::Stall);
    assert_eq!(host.state().update_passes(), 1);
    assert_eq!(
        host.app().world().resource::<Time<Fixed>>().elapsed(),
        host.app().world().resource::<Time<Fixed>>().timestep()
    );

    let seen = host.app().world().resource::<SeenMessages>();
    assert_eq!(seen.fixed, vec![(KeyCode::Enter, ButtonState::Pressed)]);
    assert_eq!(seen.update, seen.fixed);
}

#[test]
fn inert_headless_app_config_and_surface_upload_without_gpu() {
    let (width, height) = probe_size();
    assert!(
        !(width.get() * 4).is_multiple_of(256),
        "probe row stride must exercise non-256-byte alignment"
    );

    let config = HeadlessConfig::software_vulkan(width, height);
    let mut app = App::new();
    configure_headless_app_with(&mut app, config, |plugins| {
        plugins.set(RenderPlugin {
            render_creation: WgpuSettings {
                backends: None,
                ..default()
            }
            .into(),
            synchronous_pipeline_compilation: true,
            ..default()
        })
    })
    .expect("configure GPU-free headless app");

    let state = StartupHostState::new(StartupCondition::ValidExisting, KeyBindings::default())
        .expect("valid host state");
    install_startup_clock(&mut app, state);
    let surface = install_probe_display(&mut app).expect("install probe display");

    assert_eq!(
        app.world().resource::<DisplayOutputTarget>().size(),
        (PROBE_WIDTH, PROBE_HEIGHT)
    );
    assert_eq!(
        app.world().resource::<Time<Fixed>>().timestep(),
        Time::<Fixed>::from_hz(DEFAULT_FIXED_HZ).timestep()
    );
    assert!(matches!(
        *app.world().resource::<TimeUpdateStrategy>(),
        TimeUpdateStrategy::FixedTimesteps(0)
    ));
    assert!(app.world().contains_resource::<Messages<KeyboardInput>>());
    assert!(!app.world().resource::<StartupHostState>().probe_dirty());

    // Step once via KeyboardEdgeFeeder and verify surface upload runs cleanly.
    let mut feeder = KeyboardEdgeFeeder::new();
    feeder.step(&mut app, &[]).expect("inert headless step");
    assert_eq!(app.world().resource::<StartupHostState>().uploads(), 1);
    assert!(!app.world().resource::<StartupHostState>().probe_dirty());

    // Explicit clear + re-upload through kit_bevy_host surface helpers.
    {
        let expected_rgb = app.world().resource::<StartupHostState>().render_probe();
        let mut images = app.world_mut().resource_mut::<Assets<Image>>();
        clear_rgba8_image(&mut images, &surface.image, width, height, [1, 2, 3, 255])
            .expect("clear surface");
        upload_rgb24_to_rgba8_image(&mut images, &surface.image, width, height, &expected_rgb)
            .expect("re-upload probe RGB24");
    }
    assert!(app.world().contains_resource::<ProbeSurface>());

    // Invalid config controls fail closed with HostError::InvalidConfig.
    let bad_hz = HeadlessConfig::new(
        width,
        height,
        0.0,
        AdapterPolicy::SoftwareVulkan,
        DEFAULT_TIMEOUT,
    )
    .unwrap_err();
    assert!(matches!(bad_hz, HostError::InvalidConfig(_)));
    let zero_timeout = HeadlessConfig::new(
        width,
        height,
        DEFAULT_FIXED_HZ,
        AdapterPolicy::SoftwareVulkan,
        Duration::ZERO,
    )
    .unwrap_err();
    assert!(matches!(zero_timeout, HostError::InvalidConfig(_)));
}

#[test]
fn typed_start_errors_leave_machine_unmutated() {
    let bindings = KeyBindings::default();

    // 1. ImpossibleDpad via simultaneous Up + Down leaves machine unmutated.
    let mut host = inert_host(StartupCondition::ValidExisting, bindings);
    let before = *host.state().machine();
    let err = host
        .step_keys(&[bindings.up, bindings.down])
        .expect_err("opposite D-pad must fail");
    assert_eq!(
        err,
        ClientError::Start(StartError::ImpossibleDpad(Pad::UP | Pad::DOWN))
    );
    assert_eq!(*host.state().machine(), before);
    let err_probe = decode_probe(&host.state().render_probe()).expect("decode error probe");
    assert!(err_probe.has_error);
    // Recover on next valid input.
    let recovered = host.step_keys(&[]).expect("recover after ImpossibleDpad");
    assert_eq!(recovered.sample.host_frame, 1);
    assert!(
        !decode_probe(&host.state().render_probe())
            .unwrap()
            .has_error
    );

    // 2. ValidBootInputWindowExceeded on second pulse during ValidExisting boot.
    let mut valid_host = inert_host(StartupCondition::ValidExisting, bindings);
    step_neutral(&mut valid_host, usize::from(POWER_ON_STALL_FRAMES));
    valid_host.step_keys(&[bindings.a]).unwrap();
    valid_host.step_keys(&[]).unwrap();
    let before_race = *valid_host.state().machine();
    let race_err = valid_host
        .step_keys(&[bindings.a])
        .expect_err("second pulse during valid boot must fail");
    assert_eq!(
        race_err,
        ClientError::Start(StartError::ValidBootInputWindowExceeded { pad: Pad::A })
    );
    assert_eq!(*valid_host.state().machine(), before_race);

    // 3. UnsupportedTitleBranch via B | Left on active title.
    let mut title_host = inert_host(StartupCondition::ValidExisting, bindings);
    step_neutral(
        &mut title_host,
        usize::from(POWER_ON_STALL_FRAMES)
            + usize::from(BOOT_POLLS_VALID_EXISTING)
            + usize::from(INTRO_SKIP_ACCEPT_OFFSET),
    );
    title_host.step_keys(&[bindings.start]).unwrap();
    step_neutral(
        &mut title_host,
        usize::from(INTRO_SKIP_TRANSITION_FRAMES) + usize::from(TITLE_LOCKOUT_TICKS),
    );
    let before_alt = *title_host.state().machine();
    let alt_err = title_host
        .step_keys(&[bindings.b, bindings.left])
        .expect_err("B|Left on active title must fail");
    assert_eq!(
        alt_err,
        ClientError::Start(StartError::UnsupportedTitleBranch)
    );
    assert_eq!(*title_host.state().machine(), before_alt);

    // 4. DemoModeUnsupported when intro reaches offset +1879 unskipped.
    let mut demo_host = inert_host(StartupCondition::ValidExisting, bindings);
    step_neutral(
        &mut demo_host,
        usize::from(POWER_ON_STALL_FRAMES)
            + usize::from(BOOT_POLLS_VALID_EXISTING)
            + usize::from(INTRO_DEMO_ENTRY_OFFSET),
    );
    let before_demo = *demo_host.state().machine();
    let demo_err = demo_host
        .step_keys(&[])
        .expect_err("demo mode entry must fail");
    assert_eq!(
        demo_err,
        ClientError::Start(StartError::DemoModeUnsupported)
    );
    assert_eq!(*demo_host.state().machine(), before_demo);

    // 5. AlreadySelected after menu exit.
    let mut exit_host = inert_host(StartupCondition::ValidExisting, bindings);
    drive_to_menu(&mut exit_host, |_, _| Ok(())).unwrap();
    exit_host.step_keys(&[bindings.a]).unwrap();
    let before_post_exit = *exit_host.state().machine();
    let post_err = exit_host
        .step_keys(&[])
        .expect_err("step after exit must fail");
    assert_eq!(
        post_err,
        ClientError::Start(StartError::AlreadySelected { selected: 0 })
    );
    assert_eq!(*exit_host.state().machine(), before_post_exit);
}

#[test]
fn negative_controls_wrong_binding_stall_cursor_observation_and_adapter_fail() {
    // --- 1. Wrong binding control ---
    let defaults = KeyBindings::default();
    let dup = KeyBindings {
        a: defaults.start,
        ..defaults
    };
    assert!(matches!(
        dup.validate(),
        Err(ClientError::InvalidKeyBinding(_))
    ));
    assert!(matches!(
        StartupHostState::new(StartupCondition::ValidExisting, dup),
        Err(ClientError::InvalidKeyBinding(_))
    ));

    let rebound = KeyBindings {
        start: KeyCode::KeyP,
        ..defaults
    };
    let mut expected_host = inert_host(StartupCondition::ValidExisting, KeyBindings::default());
    let mut wrong_key_host = inert_host(StartupCondition::ValidExisting, rebound);
    let pre_skip = usize::from(POWER_ON_STALL_FRAMES)
        + usize::from(BOOT_POLLS_VALID_EXISTING)
        + usize::from(INTRO_SKIP_ACCEPT_OFFSET);
    step_neutral(&mut expected_host, pre_skip);
    step_neutral(&mut wrong_key_host, pre_skip);
    let ok_skip = expected_host.step_keys(&[KeyCode::Enter]).unwrap();
    let missed_skip = wrong_key_host.step_keys(&[KeyCode::Enter]).unwrap();
    assert_eq!(ok_skip.event, StartEvent::IntroSkipped);
    assert_eq!(missed_skip.event, StartEvent::None);
    assert_eq!(
        verify_probe_observation(
            expected_host.state().observation(),
            &wrong_key_host.state().render_probe(),
        ),
        Err(ClientError::ObservationMismatch(Mismatch::Held {
            expected: Pad::START,
            actual: Pad::EMPTY,
        }))
    );
    assert!(matches!(
        verify_rgb24_exact(
            &expected_host.state().render_probe(),
            &wrong_key_host.state().render_probe(),
        ),
        Err(ClientError::ProbeMismatch { .. })
    ));

    // --- 2. Stall control ---
    let mut stall_neutral = inert_host(StartupCondition::ValidExisting, KeyBindings::default());
    let mut stall_pressed = inert_host(StartupCondition::ValidExisting, KeyBindings::default());
    for frame in 1..=POWER_ON_STALL_FRAMES {
        let s0 = stall_neutral.step_keys(&[]).unwrap();
        let s1 = stall_pressed
            .step_keys(if frame == 3 { &[KeyCode::Enter] } else { &[] })
            .unwrap();
        assert_eq!(s0.sample, s1.sample);
        assert_eq!(s1.sample.nmi_clock, 0);
        assert_eq!(s1.sample.held, Pad::EMPTY);
    }
    // Diverging StartupCondition fails at ValidExisting's boot-completion stall (frame 19).
    let mut cond_valid = inert_host(StartupCondition::ValidExisting, KeyBindings::default());
    let mut cond_init = inert_host(StartupCondition::InitialOrBadHeader, KeyBindings::default());
    let pre_valid_boot_stall =
        usize::from(POWER_ON_STALL_FRAMES) + usize::from(BOOT_POLLS_VALID_EXISTING);
    step_neutral(&mut cond_valid, pre_valid_boot_stall);
    step_neutral(&mut cond_init, pre_valid_boot_stall);
    let valid_stall = cond_valid.step_keys(&[]).unwrap();
    let init_poll = cond_init.step_keys(&[]).unwrap();
    assert_eq!(valid_stall.sample.step, ClockStep::Stall);
    assert_eq!(init_poll.sample.step, ClockStep::Poll);
    assert_eq!(
        Observation::from_machine(cond_valid.state().machine())
            .first_mismatch(Observation::from_machine(cond_init.state().machine())),
        Some(Mismatch::NmiClock {
            expected: BOOT_POLLS_VALID_EXISTING,
            actual: BOOT_POLLS_VALID_EXISTING + 1,
        })
    );
    assert!(matches!(
        verify_rgb24_exact(
            &cond_valid.state().render_probe(),
            &cond_init.state().render_probe(),
        ),
        Err(ClientError::ProbeMismatch { .. })
    ));

    // --- 3. Cursor & Observation control ---
    let bindings = KeyBindings::default();
    let mut cursor_down = inert_host(StartupCondition::ValidExisting, bindings);
    let mut cursor_up = inert_host(StartupCondition::ValidExisting, bindings);
    drive_to_menu(&mut cursor_down, |_, _| Ok(())).unwrap();
    drive_to_menu(&mut cursor_up, |_, _| Ok(())).unwrap();
    cursor_down.step_keys(&[bindings.down]).unwrap();
    cursor_up.step_keys(&[bindings.up]).unwrap();
    assert_eq!(
        cursor_down
            .state()
            .observation()
            .first_mismatch(cursor_up.state().observation()),
        Some(Mismatch::Held {
            expected: Pad::DOWN,
            actual: Pad::UP,
        })
    );
    // After neutral release, held/pressed match, isolating pure cursor index mismatch.
    cursor_down.step_keys(&[]).unwrap();
    cursor_up.step_keys(&[]).unwrap();
    let down_probe = cursor_down.state().render_probe();
    let up_probe = cursor_up.state().render_probe();
    assert_eq!(
        verify_probe_observation(cursor_down.state().observation(), &up_probe),
        Err(ClientError::ObservationMismatch(Mismatch::CursorIndex {
            expected: 1,
            actual: 3,
        }))
    );
    assert!(matches!(
        verify_rgb24_exact(&down_probe, &up_probe),
        Err(ClientError::ProbeMismatch { .. })
    ));

    // Single-bit pixel corruption in active cursor lane and corner sentinels fails both checks.
    for (x, y, ch) in [(0, 0, 0), (23, 0, 1), (4, 8, 1), (23, 15, 2)] {
        let mut flipped = down_probe.clone();
        flipped[(y * PROBE_WIDTH as usize + x) * 3 + ch] ^= 1;
        assert!(matches!(
            verify_rgb24_exact(&down_probe, &flipped),
            Err(ClientError::ProbeMismatch { x: mx, y: my, .. }) if (mx, my) == (x, y)
        ));
        assert!(matches!(
            decode_probe(&flipped),
            Err(ClientError::ProbeDecode(_))
        ));
    }

    // --- 4. Adapter policy control ---
    let lavapipe = AdapterReceipt {
        name: "llvmpipe".into(),
        backend: AdapterBackend::Vulkan,
        device_type: AdapterDeviceType::Cpu,
        driver: "llvmpipe".into(),
        driver_info: "Mesa".into(),
    };
    assert!(lavapipe.verify(AdapterPolicy::SoftwareVulkan).is_ok());

    for bad in [
        AdapterReceipt {
            device_type: AdapterDeviceType::DiscreteGpu,
            ..lavapipe.clone()
        },
        AdapterReceipt {
            device_type: AdapterDeviceType::IntegratedGpu,
            ..lavapipe.clone()
        },
        AdapterReceipt {
            device_type: AdapterDeviceType::VirtualGpu,
            ..lavapipe.clone()
        },
        AdapterReceipt {
            backend: AdapterBackend::Dx12,
            ..lavapipe.clone()
        },
        AdapterReceipt {
            backend: AdapterBackend::Metal,
            ..lavapipe.clone()
        },
        AdapterReceipt {
            backend: AdapterBackend::Gl,
            ..lavapipe.clone()
        },
        AdapterReceipt {
            backend: AdapterBackend::Noop,
            ..lavapipe.clone()
        },
    ] {
        assert!(matches!(
            bad.verify(AdapterPolicy::SoftwareVulkan),
            Err(HostError::AdapterMismatch {
                policy: AdapterPolicy::SoftwareVulkan,
                ..
            })
        ));
    }
    let noop = AdapterReceipt {
        backend: AdapterBackend::Noop,
        ..lavapipe
    };
    assert!(matches!(
        noop.verify(AdapterPolicy::Auto),
        Err(HostError::AdapterMismatch {
            policy: AdapterPolicy::Auto,
            ..
        })
    ));

    // Confirm probe dimensions match NonZeroU32 expectation.
    let (w, h) = probe_size();
    assert_eq!(
        (w, h),
        (NonZeroU32::new(24).unwrap(), NonZeroU32::new(16).unwrap())
    );
}

#[test]
fn diagnostic_scenario_covers_all_conditions_choices_and_ppm_encoding() {
    for condition in [
        StartupCondition::InitialOrBadHeader,
        StartupCondition::CorruptedPayload,
        StartupCondition::ValidExisting,
    ] {
        for choice in 0..CHOICE_COUNT {
            let report = run_diagnostic(DiagnosticOptions {
                mode: DiagnosticMode::Inert,
                condition,
                choice,
            })
            .expect("inert diagnostic succeeds");
            assert_eq!(report.adapter, None);
            assert_eq!(report.condition, condition);
            assert_eq!(
                report.final_stage,
                StartStage::Selected { selected: choice }
            );
            assert_eq!(
                report.final_observation.cursor,
                Some(CursorObservation::Exited {
                    sprite_y: CURSOR_SPRITE_Y_HIDDEN,
                })
            );
            assert_eq!(report.final_rgb24.len(), PROBE_RGB_LEN);
            let ppm = encode_ppm(&report.final_rgb24).expect("encode PPM");
            assert!(ppm.starts_with(b"P6\n24 16\n255\n"));
            assert_eq!(ppm.len(), b"P6\n24 16\n255\n".len() + PROBE_RGB_LEN);
        }
    }

    let err = run_diagnostic(DiagnosticOptions {
        mode: DiagnosticMode::Inert,
        condition: StartupCondition::ValidExisting,
        choice: CHOICE_COUNT,
    })
    .unwrap_err();
    assert_eq!(
        err,
        ClientError::InvalidChoice {
            choice: CHOICE_COUNT,
            count: CHOICE_COUNT,
        }
    );
}

// Exercise the installed CLI, including its non-clobbering file contract.
#[test]
fn cli_reports_the_selected_row_and_leaves_existing_files_untouched() {
    use std::{fs, process::Command};

    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("probe output.ppm");
    let run = |choice: &str| {
        Command::new(env!("CARGO_BIN_EXE_audible-client"))
            .args([
                "--mode",
                "inert",
                "--condition",
                "corrupted",
                "--choice",
                choice,
                "--dump-ppm",
            ])
            .arg(&output)
            .current_dir(dir.path())
            .output()
            .unwrap()
    };

    let invalid = run("4");
    assert!(!invalid.status.success());
    assert!(!output.exists());

    let ok = run("3");
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let bytes = fs::read(&output).unwrap();
    let rgb = bytes
        .strip_prefix(b"P6\n24 16\n255\n")
        .expect("24×16 RGB probe");
    let result = decode_probe(rgb).unwrap();
    assert_eq!(result.condition, StartupCondition::CorruptedPayload);
    assert_eq!(result.stage, StartStage::Selected { selected: 3 });

    let duplicate = run("0");
    assert!(!duplicate.status.success());
    assert_eq!(fs::read(&output).unwrap(), bytes);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn cli_refuses_staging_names_and_dangling_output_links() {
    use std::{fs, process::Command};

    let dir = tempfile::tempdir().unwrap();
    let dump = |name| {
        Command::new(env!("CARGO_BIN_EXE_audible-client"))
            .args(["--mode", "inert", "--dump-ppm", name])
            .current_dir(dir.path())
            .output()
            .unwrap()
    };
    let clash = dump(".KIT-evidence-output.ppm");
    assert!(!clash.status.success());
    assert!(String::from_utf8_lossy(&clash.stderr).contains("reserved staging name"));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

    #[cfg(unix)]
    {
        let link = dir.path().join("probe.ppm");
        std::os::unix::fs::symlink("missing.ppm", &link).unwrap();
        assert!(!dump("probe.ppm").status.success());
        assert_eq!(
            fs::read_link(link).unwrap(),
            std::path::Path::new("missing.ppm")
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[cfg(unix)]
#[test]
fn a_restrictive_umask_still_leaves_the_probe_readable_by_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    use std::{fs, process::Command};

    let dir = tempfile::tempdir().unwrap();
    let run = Command::new("sh")
        .args(["-ec", r#"umask 0777; exec "$@""#, "probe"])
        .arg(env!("CARGO_BIN_EXE_audible-client"))
        .args(["--mode", "inert", "--dump-ppm", "probe.ppm"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    let output = dir.path().join("probe.ppm");
    assert_eq!(
        fs::metadata(&output).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let bytes = fs::read(output).unwrap();
    decode_probe(bytes.strip_prefix(b"P6\n24 16\n255\n").unwrap()).unwrap();
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
