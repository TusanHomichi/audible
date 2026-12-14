//! Software-Vulkan (lavapipe) integration tests for `audible-client` as a
//! `kit-bevy-host` and `audible-verify` consumer.
//!
//! Run explicitly under Mesa lavapipe with `VK_DRIVER_FILES` pointing at
//! `lvp_icd.x86_64.json`:
//! `cargo test -p audible-client --test lavapipe -- --ignored`

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::Duration;

use audible_client::probe::{
    PROBE_HEIGHT, PROBE_WIDTH, ProbeStepKind, decode_probe, probe_size, verify_probe_observation,
    verify_rgb24_exact,
};
use audible_client::scenario::{drive_to_menu, synthetic_classifier, synthetic_save};
use audible_client::{
    ClientError, KeyBindings, ProbeSurface, StartupDriver, StartupHostState, StartupOffscreenHost,
    read_startup_clock,
};
use audible_core::{
    BOOT_POLLS_CORRUPTED_PAYLOAD, BOOT_POLLS_VALID_EXISTING, CURSOR_SPRITE_Y_BASE,
    CURSOR_SPRITE_Y_HIDDEN, CURSOR_SPRITE_Y_STEP, ClockStep, CursorEvent, INTRO_SKIP_ACCEPT_OFFSET,
    POWER_ON_STALL_FRAMES, Pad, StartError, StartEvent, StartStage, StartupCondition,
};
use audible_verify::{CursorObservation, Mismatch};
use bevy::ecs::message::Messages;
use bevy::input::keyboard::KeyboardInput;
use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::render_resource::TextureUsages;
use bevy::render::renderer::RenderAdapterInfo;
use kit_bevy_host::{
    AdapterBackend, AdapterDeviceType, AdapterPolicy, AdapterReceipt, DEFAULT_FIXED_HZ,
    DisplayOutputTarget, HeadlessConfig, HostError, clear_rgba8_image,
};

static GPU_LOCK: Mutex<()> = Mutex::new(());

fn gpu_host(condition: StartupCondition, bindings: KeyBindings) -> StartupOffscreenHost {
    let state = StartupHostState::new(condition, bindings).expect("valid bindings");
    StartupOffscreenHost::software_vulkan(state).expect("boot software Vulkan startup host")
}

fn step_neutral(host: &mut impl StartupDriver, frames: usize) {
    for _ in 0..frames {
        host.step_keys(&[]).expect("neutral step");
    }
}

fn fixed_elapsed(host: &StartupOffscreenHost) -> Duration {
    host.app().world().resource::<Time<Fixed>>().elapsed()
}

fn fixed_timestep(host: &StartupOffscreenHost) -> Duration {
    host.app().world().resource::<Time<Fixed>>().timestep()
}

fn assert_software_vulkan_attestation(host: &StartupOffscreenHost) {
    let receipt = host.adapter_receipt().clone();
    receipt
        .verify(AdapterPolicy::SoftwareVulkan)
        .expect("live receipt must satisfy SoftwareVulkan");
    assert_eq!(receipt.backend, AdapterBackend::Vulkan);
    assert_eq!(receipt.device_type, AdapterDeviceType::Cpu);
    assert!(!receipt.name.is_empty());

    let raw_info = host
        .app()
        .get_sub_app(RenderApp)
        .expect("finished app must have RenderApp")
        .world()
        .resource::<RenderAdapterInfo>();
    assert_eq!(AdapterReceipt::from_adapter_info(raw_info), receipt);

    // Negative controls on mutated live receipts.
    for wrong_device in [
        AdapterDeviceType::DiscreteGpu,
        AdapterDeviceType::IntegratedGpu,
        AdapterDeviceType::VirtualGpu,
        AdapterDeviceType::Other,
    ] {
        let mut wrong = receipt.clone();
        wrong.device_type = wrong_device;
        assert!(matches!(
            wrong.verify(AdapterPolicy::SoftwareVulkan),
            Err(HostError::AdapterMismatch {
                policy: AdapterPolicy::SoftwareVulkan,
                ..
            })
        ));
    }
    for wrong_backend in [
        AdapterBackend::Dx12,
        AdapterBackend::Metal,
        AdapterBackend::Gl,
        AdapterBackend::BrowserWebGpu,
        AdapterBackend::Noop,
    ] {
        let mut wrong = receipt.clone();
        wrong.backend = wrong_backend;
        assert!(matches!(
            wrong.verify(AdapterPolicy::SoftwareVulkan),
            Err(HostError::AdapterMismatch {
                policy: AdapterPolicy::SoftwareVulkan,
                ..
            })
        ));
    }
    let mut noop = receipt;
    noop.backend = AdapterBackend::Noop;
    assert!(matches!(
        noop.verify(AdapterPolicy::Auto),
        Err(HostError::AdapterMismatch {
            policy: AdapterPolicy::Auto,
            ..
        })
    ));
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD"]
fn lavapipe_pre_tick_full_startup_skipped_and_repeated_renders() {
    let _guard = GPU_LOCK.lock().unwrap_or_else(|err| err.into_inner());

    let bindings = KeyBindings::default();
    let mut host = gpu_host(StartupCondition::ValidExisting, bindings);
    assert_software_vulkan_attestation(&host);

    // 1. Pre-tick render with zero simulation advancement.
    assert_eq!(host.state().machine().clock().host_frame(), 0);
    assert_eq!(fixed_elapsed(&host), Duration::ZERO);
    assert_eq!(host.state().update_passes(), 0);
    assert_eq!(host.state().uploads(), 0);

    host.prepare().expect("prepare pre-tick display");
    assert_eq!(host.state().machine().clock().host_frame(), 0);
    assert_eq!(fixed_elapsed(&host), Duration::ZERO);
    assert!(host.state().update_passes() >= 2);
    assert_eq!(host.state().uploads(), 0);

    let passes_after_prepare = host.state().update_passes();
    let (pre_rgb, pre_tel) = host.verify_probe().expect("verify pre-tick readback");
    assert_eq!(host.state().update_passes(), passes_after_prepare);
    assert_eq!(pre_tel.step_kind, ProbeStepKind::PreTick);
    assert_eq!(pre_tel.stage, StartStage::PowerOn);
    assert_eq!(pre_tel.observation.cursor, None);

    // 1-bit pixel flip negative controls across row start, pre-padding edge, and bottom-right corner.
    for (x, y, ch) in [
        (0, 0, 0),
        (PROBE_WIDTH as usize - 1, 0, 1),
        (PROBE_WIDTH as usize - 1, PROBE_HEIGHT as usize - 1, 2),
    ] {
        let mut flipped = pre_rgb.clone();
        flipped[(y * PROBE_WIDTH as usize + x) * 3 + ch] ^= 1;
        assert!(matches!(
            verify_rgb24_exact(&pre_rgb, &flipped),
            Err(ClientError::ProbeMismatch { x: mx, y: my, .. }) if (mx, my) == (x, y)
        ));
    }

    // 2. Repeated render: settled read_rgb24 short-circuits; rerender forces a real zero-step pass.
    let settled_again = host.read_rgb24().expect("second settled read");
    assert_eq!(host.state().update_passes(), passes_after_prepare);
    assert_eq!(settled_again, pre_rgb);

    let forced_rgb = host
        .rerender_and_read_rgb24()
        .expect("forced zero-step rerender");
    assert!(host.state().update_passes() > passes_after_prepare);
    assert_eq!(host.state().uploads(), 0);
    assert_eq!(host.state().machine().clock().host_frame(), 0);
    assert_eq!(fixed_elapsed(&host), Duration::ZERO);
    verify_rgb24_exact(&pre_rgb, &forced_rgb).expect("forced rerender stays bit-identical");

    // 3. Drive full startup sequence while skipping all intermediate GPU readbacks.
    let entered = drive_to_menu(&mut host, |_, _| Ok(())).expect("drive to menu");
    assert_eq!(entered.sample.host_frame, 168);
    assert_eq!(entered.sample.polled_ticks, 158);
    assert_eq!(fixed_elapsed(&host), fixed_timestep(&host) * 168);

    let (menu0_rgb, menu0_tel) = host.verify_probe().expect("verify Menu entry readback");
    assert_eq!(menu0_tel.stage, StartStage::Menu);
    assert_eq!(menu0_tel.active_lane, Some(0));
    assert_eq!(
        menu0_tel.observation.cursor,
        Some(CursorObservation::Active {
            index: 0,
            repeat_timer: 0,
            sprite_y: CURSOR_SPRITE_Y_BASE,
        })
    );

    // Move Down (0 -> 1), release, then Down | A moves 1 -> 2 and exits.
    let down = host.step_keys(&[bindings.down]).expect("menu down");
    assert_eq!(
        down.event,
        StartEvent::Menu(CursorEvent::Moved {
            index: 1,
            repeated: false,
        })
    );
    let (menu1_rgb, menu1_tel) = host.verify_probe().expect("verify Menu lane 1 readback");
    assert_eq!(menu1_tel.active_lane, Some(1));
    assert_eq!(
        menu1_tel.observation.cursor,
        Some(CursorObservation::Active {
            index: 1,
            repeat_timer: 20,
            sprite_y: CURSOR_SPRITE_Y_BASE + CURSOR_SPRITE_Y_STEP,
        })
    );

    host.step_keys(&[]).expect("release down");
    let exit = host
        .step_keys(&[bindings.down, bindings.a])
        .expect("down + A exit");
    assert_eq!(
        exit.event,
        StartEvent::Menu(CursorEvent::Exited { selected: 2 })
    );
    let (exit_rgb, exit_tel) = host.verify_probe().expect("verify Selected readback");
    assert_eq!(exit_tel.stage, StartStage::Selected { selected: 2 });
    assert_eq!(exit_tel.active_lane, None);
    assert_eq!(exit_tel.selected_lane, Some(2));
    assert_eq!(
        exit_tel.observation.cursor,
        Some(CursorObservation::Exited {
            sprite_y: CURSOR_SPRITE_Y_HIDDEN,
        })
    );

    // Forced rerender on Selected keeps clock/uploads frozen and pixels identical.
    let uploads_before_rerender = host.state().uploads();
    let frame_before_rerender = host.state().machine().clock().host_frame();
    let exit_rerender = host.rerender_and_read_rgb24().expect("rerender Selected");
    assert_eq!(host.state().uploads(), uploads_before_rerender);
    assert_eq!(
        host.state().machine().clock().host_frame(),
        frame_before_rerender
    );
    verify_rgb24_exact(&exit_rgb, &exit_rerender).expect("Selected rerender bit-identical");

    // Post-exit step fails closed with AlreadySelected without advancing StartMachine.
    let post_err = host
        .step_keys(&[])
        .expect_err("step after exit must fail with AlreadySelected");
    assert_eq!(
        post_err,
        ClientError::Start(StartError::AlreadySelected { selected: 2 })
    );
    assert_eq!(
        host.state().machine().clock().host_frame(),
        frame_before_rerender
    );

    // 4. Skipped-render run must match an intermediate-rendered run bit-for-bit.
    let mut dense_host = gpu_host(StartupCondition::ValidExisting, bindings);
    drive_to_menu(&mut dense_host, |driver, _| {
        driver.verify_probe().map(|_| ())
    })
    .expect("drive dense checkpoint host to menu");
    let dense_menu0 = dense_host.read_rgb24().expect("dense Menu entry RGB24");
    verify_rgb24_exact(&menu0_rgb, &dense_menu0).expect("skipped vs dense Menu entry exact");

    dense_host.step_keys(&[bindings.down]).unwrap();
    let dense_menu1 = dense_host.read_rgb24().expect("dense Menu lane 1 RGB24");
    verify_rgb24_exact(&menu1_rgb, &dense_menu1).expect("skipped vs dense Menu lane 1 exact");

    dense_host.step_keys(&[]).unwrap();
    dense_host.step_keys(&[bindings.down, bindings.a]).unwrap();
    let dense_exit = dense_host.read_rgb24().expect("dense Selected RGB24");
    verify_rgb24_exact(&exit_rgb, &dense_exit).expect("skipped vs dense Selected exact");
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD"]
fn lavapipe_first_input_before_prepare_and_synthetic_save_conditions() {
    let _guard = GPU_LOCK.lock().unwrap_or_else(|err| err.into_inner());

    // 1. Immediate first step before any prepare() or readback.
    let mut host = gpu_host(StartupCondition::InitialOrBadHeader, KeyBindings::default());
    assert_software_vulkan_attestation(&host);
    assert_eq!(host.state().update_passes(), 0);

    let first = host
        .step_keys(&[KeyCode::Enter])
        .expect("immediate first step before prepare");
    assert_eq!(first.sample.host_frame, 1);
    assert_eq!(first.sample.step, ClockStep::Stall);
    assert_eq!(fixed_elapsed(&host), fixed_timestep(&host));
    assert_eq!(host.driver().held_keys(), &BTreeSet::from([KeyCode::Enter]));

    let (_, tel) = host
        .verify_probe()
        .expect("verify RGB24 after immediate first step");
    assert_eq!(host.state().machine().clock().host_frame(), 1);
    assert_eq!(fixed_elapsed(&host), fixed_timestep(&host));
    assert_eq!(tel.condition, StartupCondition::InitialOrBadHeader);
    assert_eq!(tel.step_kind, ProbeStepKind::Stall);
    assert_eq!(tel.host_frame_low16, 1);
    assert_eq!(tel.observation.held, Pad::EMPTY);

    // 2. Synthetic corrupted save via StartMachine::from_save (54 boot polls -> Intro at frame 60).
    let classifier = synthetic_classifier();
    let corrupted =
        synthetic_save(StartupCondition::CorruptedPayload).expect("corrupted synthetic save");
    let save_state =
        StartupHostState::from_save(Some(&corrupted), &classifier, KeyBindings::default())
            .expect("classify corrupted save");
    let mut save_host =
        StartupOffscreenHost::software_vulkan(save_state).expect("boot corrupted-save host");
    assert_eq!(
        save_host.state().machine().startup_condition(),
        StartupCondition::CorruptedPayload
    );
    step_neutral(
        &mut save_host,
        usize::from(POWER_ON_STALL_FRAMES) + usize::from(BOOT_POLLS_CORRUPTED_PAYLOAD),
    );
    let done = save_host.step_keys(&[]).expect("corrupted boot completion");
    assert_eq!(done.event, StartEvent::BootCompleted);
    assert_eq!(done.sample.host_frame, 60);
    assert_eq!(done.sample.polled_ticks, 54);

    let (_, boot_tel) = save_host
        .verify_probe()
        .expect("verify corrupted boot readback");
    assert_eq!(boot_tel.condition, StartupCondition::CorruptedPayload);
    assert_eq!(boot_tel.stage, StartStage::Intro);
    assert_eq!(boot_tel.step_kind, ProbeStepKind::Stall);
    assert_eq!(boot_tel.observation.nmi_clock, 54);
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD"]
fn lavapipe_negative_controls_wrong_binding_stall_cursor_and_host_errors() {
    let _guard = GPU_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let (width, height) = probe_size();

    // 1. Wrong binding control on live GPU: Enter does not skip intro when Start is rebound to KeyP.
    let rebound = KeyBindings {
        start: KeyCode::KeyP,
        ..KeyBindings::default()
    };
    let mut ok_host = gpu_host(StartupCondition::ValidExisting, KeyBindings::default());
    let mut bad_bind_host = gpu_host(StartupCondition::ValidExisting, rebound);

    let pre_skip = usize::from(POWER_ON_STALL_FRAMES)
        + usize::from(BOOT_POLLS_VALID_EXISTING)
        + usize::from(INTRO_SKIP_ACCEPT_OFFSET);
    step_neutral(&mut ok_host, pre_skip);
    step_neutral(&mut bad_bind_host, pre_skip);
    ok_host.step_keys(&[KeyCode::Enter]).unwrap();
    bad_bind_host.step_keys(&[KeyCode::Enter]).unwrap();
    let ok_skip_rgb = ok_host.read_rgb24().expect("read skipped intro");
    let bad_bind_rgb = bad_bind_host.read_rgb24().expect("read unskipped intro");
    assert!(matches!(
        verify_rgb24_exact(&ok_skip_rgb, &bad_bind_rgb),
        Err(ClientError::ProbeMismatch { .. })
    ));
    assert_eq!(
        verify_probe_observation(ok_host.state().observation(), &bad_bind_rgb),
        Err(ClientError::ObservationMismatch(Mismatch::Held {
            expected: Pad::START,
            actual: Pad::EMPTY,
        }))
    );
    assert_eq!(
        decode_probe(&bad_bind_rgb).unwrap().stage,
        StartStage::Intro
    );

    // 2. Stall & cursor negative controls on live GPU.
    let bindings = KeyBindings::default();
    let mut host = StartupOffscreenHost::new(
        StartupHostState::new(StartupCondition::ValidExisting, bindings).unwrap(),
        HeadlessConfig::new(
            width,
            height,
            DEFAULT_FIXED_HZ,
            AdapterPolicy::SoftwareVulkan,
            Duration::from_secs(2),
        )
        .expect("valid 2s timeout config"),
    )
    .expect("boot control host");
    drive_to_menu(&mut host, |_, _| Ok(())).unwrap();

    // Move Up (0 -> 3) and prove exact comparison against a Down (0 -> 1) reference fails.
    let mut ref_down = gpu_host(StartupCondition::ValidExisting, bindings);
    drive_to_menu(&mut ref_down, |_, _| Ok(())).unwrap();
    ref_down.step_keys(&[bindings.down]).unwrap();
    let ref_lane1_rgb = ref_down.read_rgb24().unwrap();

    host.step_keys(&[bindings.up]).unwrap();
    let actual_lane3_rgb = host.read_rgb24().unwrap();
    assert!(matches!(
        verify_rgb24_exact(&ref_lane1_rgb, &actual_lane3_rgb),
        Err(ClientError::ProbeMismatch { .. })
    ));
    assert_eq!(
        verify_probe_observation(ref_down.state().observation(), &actual_lane3_rgb),
        Err(ClientError::ObservationMismatch(Mismatch::Held {
            expected: Pad::DOWN,
            actual: Pad::UP,
        }))
    );
    assert_eq!(
        decode_probe(&actual_lane3_rgb).unwrap().active_lane,
        Some(3)
    );

    // Stale-frame negative control via clear_rgba8_image while settled -> forced rerender picks it up.
    {
        let surface = host.app().world().resource::<ProbeSurface>().clone();
        let mut images = host.app_mut().world_mut().resource_mut::<Assets<Image>>();
        clear_rgba8_image(
            &mut images,
            &surface.image,
            width,
            height,
            [19, 137, 211, 255],
        )
        .expect("clear surface while settled");
    }
    let stale = host
        .read_rgb24()
        .expect("settled read returns prior GPU target");
    verify_rgb24_exact(&actual_lane3_rgb, &stale).expect("settled read holds prior frame");
    let cleared = host
        .rerender_and_read_rgb24()
        .expect("forced rerender sees cleared surface");
    let expected_clear = [19u8, 137, 211].repeat((PROBE_WIDTH * PROBE_HEIGHT) as usize);
    verify_rgb24_exact(&expected_clear, &cleared).expect("forced rerender returns cleared pixels");

    // 3. Readiness gate Err and Ok(false) fail closed even when settled.
    let gate_err = {
        let (app, driver) = host.parts_mut();
        driver
            .read_rgb24(
                app,
                |_| Err("synthetic gate failure".to_owned()),
                read_startup_clock,
            )
            .expect_err("failing gate must not be bypassed")
    };
    assert!(matches!(gate_err, HostError::ReadinessGate(_)));

    host.prepare().expect("re-settle after gate Err");
    let timeout_err = {
        let (app, driver) = host.parts_mut();
        driver
            .read_rgb24(app, |_| Ok(false), read_startup_clock)
            .expect_err("false gate must time out")
    };
    assert!(matches!(timeout_err, HostError::PrepareTimeout { .. }));

    // 4. Removing COPY_SRC fails with InvalidOutputTexture without poisoning the driver.
    let output_handle = host
        .app()
        .world()
        .resource::<DisplayOutputTarget>()
        .image()
        .clone();
    host.app_mut()
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .get_mut(&output_handle)
        .expect("output image")
        .texture_descriptor
        .usage
        .remove(TextureUsages::COPY_SRC);
    host.parts_mut().1.mark_dirty();
    let tex_err = host
        .read_rgb24()
        .expect_err("missing COPY_SRC must fail closed");
    assert!(matches!(
        tex_err,
        ClientError::Host(HostError::InvalidOutputTexture { .. })
    ));
    assert_eq!(host.driver().poison_reason(), None);

    // 5. Removing Messages<KeyboardInput> fails closed without mutating held keys or StartMachine.
    let frame_before = host.state().machine().clock().host_frame();
    let held_before = host.driver().held_keys().clone();
    host.app_mut()
        .world_mut()
        .remove_resource::<Messages<KeyboardInput>>();
    let missing_err = host
        .step_keys(&[KeyCode::Enter])
        .expect_err("missing keyboard messages must fail closed");
    assert_eq!(
        missing_err,
        ClientError::Host(HostError::MissingResource("Messages<KeyboardInput>"))
    );
    assert_eq!(host.driver().held_keys(), &held_before);
    assert_eq!(host.state().machine().clock().host_frame(), frame_before);

    // 6. Clock drift during zero-step rerender fails closed with HostError::RenderAdvancedClock.
    #[derive(Resource, Default)]
    struct ArmClockDrift(bool);

    fn corrupt_clock_in_update(arm: Res<ArmClockDrift>, mut state: ResMut<StartupHostState>) {
        if arm.0 {
            *state = StartupHostState::new(StartupCondition::InitialOrBadHeader, state.bindings())
                .expect("valid bindings");
        }
    }

    let mut drift_host = gpu_host(StartupCondition::ValidExisting, bindings);
    drift_host
        .app_mut()
        .init_resource::<ArmClockDrift>()
        .add_systems(Update, corrupt_clock_in_update);
    drift_host
        .step_keys(&[])
        .expect("advance drift app to host_frame 1");
    drift_host.prepare().expect("settle drift app");
    drift_host
        .app_mut()
        .world_mut()
        .resource_mut::<ArmClockDrift>()
        .0 = true;
    let drift_err = drift_host
        .rerender_and_read_rgb24()
        .expect_err("clock mutation during rerender must fail closed");
    assert!(matches!(
        drift_err,
        ClientError::Host(HostError::RenderAdvancedClock { .. })
    ));
    assert_eq!(drift_host.driver().poison_reason(), None);
}
