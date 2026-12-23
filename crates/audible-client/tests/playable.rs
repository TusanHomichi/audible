//! End-to-end integration tests for Audible's playable Bevy client host,
//! sandbox league mounting, 256x240 NES PPU rendering, and RP2A03 audio.

use std::path::PathBuf;

use audible_client::game_host::{GameHostState, compute_nes_viewport, step_game_session};
use audible_client::league_load::load_pack_stack;
use audible_client::smoke::run_pack_smoke;
use audible_core::{GameScreen, NES_RGB_LEN, StartStage, StartupCondition};
use audible_schema::{AspectMode, AudibleSettings, ScalingFilter};
use bevy::input::InputPlugin;
use bevy::prelude::*;
use bevy::time::{TimePlugin, TimeUpdateStrategy};
use kit_bevy_host::{DEFAULT_FIXED_HZ, KeyboardEdgeFeeder};
use kit_settings::{MigrationContext, Store};

fn sandbox_pack_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packs/sandbox")
}

#[test]
fn sandbox_smoke_runs_full_startup_match_ppu_and_rp2a03_audio() {
    let summary = run_pack_smoke(&[sandbox_pack_dir()]).expect("sandbox smoke check");
    assert_eq!(summary.pack_name, "Audible Sandbox League");
    assert!(summary.frames_stepped >= 400);
    assert!(summary.lit_pixels > 10_000);
    assert!(summary.audio_events >= 3);
    assert!(summary.audio_peak > 0.05 && summary.audio_peak <= 1.0);
}

#[test]
fn bevy_fixed_update_drives_sandbox_game_from_power_on_to_live_match() {
    let loaded = load_pack_stack(&[sandbox_pack_dir()]).expect("mount sandbox pack");
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );

    let mut app = App::new();
    app.add_plugins((TimePlugin, InputPlugin))
        .insert_resource(Time::<Fixed>::from_hz(DEFAULT_FIXED_HZ))
        .insert_resource(TimeUpdateStrategy::FixedTimesteps(0))
        .insert_resource(GameHostState::new(
            loaded.league,
            Some(loaded.content),
            StartupCondition::ValidExisting,
            store,
            None,
        ))
        .add_systems(FixedUpdate, step_game_session);

    let mut feeder = KeyboardEdgeFeeder::new();
    let mut guard = 0usize;
    loop {
        let stage = app
            .world()
            .resource::<GameHostState>()
            .session()
            .startup()
            .stage();
        if stage == StartStage::Menu {
            break;
        }
        let frame = app.world().resource::<GameHostState>().session().frame();
        let keys: &[KeyCode] = match stage {
            StartStage::Intro | StartStage::Title if frame.is_multiple_of(2) => &[KeyCode::Enter],
            _ => &[],
        };
        feeder.step(&mut app, keys).expect("step startup");
        guard += 1;
        assert!(guard < 500, "startup did not reach Menu within 500 frames");
    }

    // Confirm row 0 (PRESEASON) -> PreseasonMode -> PreseasonSelect -> Match.
    feeder
        .step(&mut app, &[KeyCode::KeyX])
        .expect("select preseason");
    assert!(matches!(
        app.world().resource::<GameHostState>().session().screen(),
        GameScreen::PreseasonMode { .. }
    ));
    feeder.step(&mut app, &[]).expect("release");
    feeder
        .step(&mut app, &[KeyCode::KeyX])
        .expect("confirm mode");
    assert!(matches!(
        app.world().resource::<GameHostState>().session().screen(),
        GameScreen::PreseasonSelect { .. }
    ));
    feeder.step(&mut app, &[]).expect("release");
    feeder.step(&mut app, &[KeyCode::Enter]).expect("kickoff");
    assert!(matches!(
        app.world().resource::<GameHostState>().session().screen(),
        GameScreen::Match { .. }
    ));

    let host = app.world().resource::<GameHostState>();
    assert_eq!(host.rgb24().len(), NES_RGB_LEN);

    // Verify 1:1 default viewport math for 1080p display (4x exact integer = 1024x960).
    let vp = compute_nes_viewport(
        UVec2::new(1920, 1080),
        AspectMode::SquarePixels,
        ScalingFilter::Integer,
    )
    .expect("1080p viewport");
    assert_eq!(vp.physical_size, UVec2::new(1024, 960));
    assert_eq!(vp.physical_position, UVec2::new(448, 60));
}
