//! End-to-end integration tests for Audible's playable Bevy client host,
//! sandbox league mounting, 256x240 NES PPU rendering, and RP2A03 audio.

use std::fs;
use std::path::{Path, PathBuf};

use audible_client::game_host::{GameHostState, compute_nes_viewport, step_game_session};
use audible_client::league_load::{discover_pack_catalog_in, load_catalog_plan, load_pack_stack};
use audible_client::smoke::run_pack_smoke;
use audible_core::{GameScreen, NES_RGB_LEN, StartStage, StartupCondition};
use audible_schema::{AspectMode, AudibleSettings, ScalingFilter};
use bevy::input::InputPlugin;
use bevy::prelude::*;
use bevy::time::{TimePlugin, TimeUpdateStrategy};
use kit_bevy_host::{DEFAULT_FIXED_HZ, KeyboardEdgeFeeder};
use kit_pack::saves::SaveScope;
use kit_settings::{MigrationContext, MigrationScan, Store};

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

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create target dir");
    for entry in fs::read_dir(src).expect("read source dir") {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target);
        } else {
            fs::copy(&path, &target).expect("copy pack file");
        }
    }
}

fn make_base_copy(dst: &Path) {
    copy_dir_recursive(&sandbox_pack_dir(), dst);
    let manifest_path = dst.join("mod.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).expect("read mod.json"))
            .expect("parse mod.json");
    manifest["id"] = serde_json::json!("base");
    manifest["kind"] = serde_json::json!("base");
    manifest["name"] = serde_json::json!("Synthetic Base League");
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("serialize mod.json"),
    )
    .expect("write base mod.json");
}

#[test]
fn loaded_league_exposes_save_plan_and_deterministic_stack_fingerprint() {
    let first = load_pack_stack(&[sandbox_pack_dir()]).expect("first sandbox mount");
    let second = load_pack_stack(&[sandbox_pack_dir()]).expect("second sandbox mount");

    assert_eq!(
        first.save_plan.scope,
        SaveScope::Profile {
            slug: "sandbox".to_owned()
        }
    );
    assert_eq!(first.stack_fingerprint, second.stack_fingerprint);
    assert_eq!(first.stack_fingerprint.sha256.len(), 64);
    assert_eq!(first.stack_fingerprint.packs.len(), 1);
    assert_eq!(first.stack_fingerprint.packs[0].id.as_str(), "sandbox");

    // Verify GameHostState::from_loaded retains save_plan and stack_fingerprint.
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let expected_fp = first.stack_fingerprint.clone();
    let expected_save = first.save_plan.clone();
    let host = GameHostState::from_loaded(first, StartupCondition::ValidExisting, store, None);
    assert_eq!(host.save_plan(), Some(&expected_save));
    assert_eq!(host.stack_fingerprint(), Some(&expected_fp));
}

#[test]
fn base_pack_presentation_overlay_keeps_vanilla_saves_while_data_patch_isolates() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    let art_mod = tmp.path().join("art-mod");
    fs::create_dir_all(art_mod.join("assets/audio/sfx")).expect("create art mod dirs");
    fs::write(
        art_mod.join("mod.json"),
        r#"{"schema_version":1,"id":"art-mod","name":"Art Mod","version":"1.0.0","kind":"overlay"}"#,
    )
    .expect("write art mod manifest");
    fs::write(art_mod.join("assets/audio/sfx/whistle.wav"), b"RIFF").expect("write art asset");

    let data_mod = tmp.path().join("season-patch");
    fs::create_dir_all(data_mod.join("patches")).expect("create data mod dirs");
    fs::write(
        data_mod.join("mod.json"),
        r#"{"schema_version":1,"id":"season-patch","name":"Season Patch","version":"1.0.0","kind":"overlay"}"#,
    )
    .expect("write data mod manifest");
    fs::write(data_mod.join("patches/season.json"), r#"{"year": 1995}"#)
        .expect("write season patch");

    let base_only = load_pack_stack(std::slice::from_ref(&base_dir)).expect("mount base");
    assert_eq!(base_only.save_plan.scope, SaveScope::Vanilla);

    let with_art = load_pack_stack(&[base_dir.clone(), art_mod]).expect("mount base + art");
    assert_eq!(with_art.save_plan.scope, SaveScope::Vanilla);
    assert_eq!(with_art.save_plan.art_only.len(), 1);
    assert_eq!(with_art.save_plan.art_only[0].as_str(), "art-mod");
    assert_ne!(
        base_only.stack_fingerprint.sha256,
        with_art.stack_fingerprint.sha256
    );
    assert_eq!(with_art.stack_fingerprint.packs.len(), 2);

    let with_data = load_pack_stack(&[base_dir, data_mod]).expect("mount base + data");
    assert_eq!(
        with_data.save_plan.scope,
        SaveScope::Profile {
            slug: "season-patch".to_owned()
        }
    );
    assert_eq!(with_data.league.year, 1995);
    assert_ne!(
        with_art.stack_fingerprint.sha256,
        with_data.stack_fingerprint.sha256
    );
}

#[test]
fn catalog_discovery_plans_mods_and_feeds_migration_scan() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let sandbox_copy = tmp.path().join("packs/sandbox");
    copy_dir_recursive(&sandbox_pack_dir(), &sandbox_copy);

    let mods_overlay = tmp.path().join("mods/year-mod");
    fs::create_dir_all(mods_overlay.join("patches")).expect("create mod dirs");
    fs::write(
        mods_overlay.join("mod.json"),
        r#"{"schema_version":1,"id":"year-mod","name":"Year Mod","version":"1.0.0","kind":"overlay"}"#,
    )
    .expect("write mod manifest");
    fs::write(
        mods_overlay.join("patches/season.json"),
        r#"{"year": 1992}"#,
    )
    .expect("write mod patch");

    let mut catalog = discover_pack_catalog_in(tmp.path());
    let scan = MigrationScan::from_catalog(&catalog);
    assert!(scan.gap().is_none());
    assert_eq!(scan.packs().len(), 2);

    let settings_path = tmp.path().join("settings.json");
    let store = Store::<AudibleSettings>::open(&settings_path, &scan);
    let mods = &store.settings().mods;
    let plan = catalog.plan(&[], mods.root.as_ref(), &mods.entries);
    let loaded = load_catalog_plan(&mut catalog, &plan).expect("mount catalog plan");
    assert_eq!(loaded.league.year, 1992);
    assert_eq!(loaded.stack_fingerprint.packs.len(), 2);
    assert_eq!(
        loaded.save_plan.scope,
        SaveScope::Profile {
            slug: "sandbox+year-mod".to_owned()
        }
    );
}

#[cfg(unix)]
#[test]
fn broken_base_symlink_surfaces_incomplete_migration_scan() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().expect("tempdir");
    let sandbox_copy = tmp.path().join("packs/sandbox");
    copy_dir_recursive(&sandbox_pack_dir(), &sandbox_copy);
    symlink(
        tmp.path().join("does-not-exist"),
        tmp.path().join("packs/base"),
    )
    .expect("create broken base symlink");

    let catalog = discover_pack_catalog_in(tmp.path());
    let scan = MigrationScan::from_catalog(&catalog);
    assert!(
        scan.gap().is_some(),
        "expected broken packs/base symlink to report an incomplete scan gap"
    );
}
