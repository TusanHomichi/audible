//! End-to-end integration tests for Audible's playable Bevy client host,
//! sandbox league mounting, 256x240 NES PPU rendering, and RP2A03 audio.

use std::fs;
use std::path::{Path, PathBuf};

use audible_client::game_host::{GameHostState, compute_nes_viewport, step_game_session};
use audible_client::league_load::{
    audible_reserved_roots, discover_default_catalog_with_fallback, discover_pack_catalog_in,
    invalid_installed_root_error, load_catalog_plan, load_pack_stack,
};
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
        .insert_resource(
            GameHostState::from_loaded(loaded, StartupCondition::ValidExisting, store, None)
                .expect("build host state"),
        )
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
    let first_fp = first
        .stack_fingerprint
        .as_ref()
        .expect("sandbox fingerprint");
    let second_fp = second
        .stack_fingerprint
        .as_ref()
        .expect("second sandbox fingerprint");
    assert_eq!(first_fp, second_fp);
    assert_eq!(first_fp.sha256.len(), 64);
    assert_eq!(first_fp.packs.len(), 1);
    assert_eq!(first_fp.packs[0].id.as_str(), "sandbox");

    // Verify GameHostState::from_loaded retains save_plan and stack_fingerprint.
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let expected_fp = first_fp.clone();
    let expected_save = first.save_plan.clone();
    let host = GameHostState::from_loaded(first, StartupCondition::ValidExisting, store, None)
        .expect("build host state");
    assert_eq!(host.save_plan(), Some(&expected_save));
    assert_eq!(host.stack_fingerprint(), Some(&expected_fp));
    assert_eq!(host.stack_fingerprint_error(), None);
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
        base_only
            .stack_fingerprint
            .as_ref()
            .expect("base fp")
            .sha256,
        with_art.stack_fingerprint.as_ref().expect("art fp").sha256
    );
    assert_eq!(with_art.stack_fingerprint.as_ref().unwrap().packs.len(), 2);

    let with_data = load_pack_stack(&[base_dir, data_mod]).expect("mount base + data");
    assert_eq!(
        with_data.save_plan.scope,
        SaveScope::Profile {
            slug: "season-patch".to_owned()
        }
    );
    assert_eq!(with_data.league.year, 1995);
    assert_ne!(
        with_art.stack_fingerprint.as_ref().expect("art fp").sha256,
        with_data
            .stack_fingerprint
            .as_ref()
            .expect("data fp")
            .sha256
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
    let reserved = audible_reserved_roots();
    let plan = catalog.plan(&reserved, mods.root.as_ref(), &mods.entries);
    let loaded = load_catalog_plan(&mut catalog, &plan).expect("mount catalog plan");
    assert_eq!(loaded.league.year, 1992);
    assert_eq!(loaded.stack_fingerprint.as_ref().unwrap().packs.len(), 2);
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

#[test]
fn explicit_pack_stack_enforces_root_first_contract() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_a = tmp.path().join("base-a");
    let base_b = tmp.path().join("base-b");
    let tc_a = tmp.path().join("tc-a");
    let tc_b = tmp.path().join("tc-b");
    make_base_copy(&base_a);
    copy_dir_recursive(&sandbox_pack_dir(), &base_b);
    copy_dir_recursive(&sandbox_pack_dir(), &tc_a);
    copy_dir_recursive(&sandbox_pack_dir(), &tc_b);
    fs::write(
        tc_a.join("mod.json"),
        r#"{"schema_version":1,"id":"tc-a","name":"TC A","version":"1.0.0","kind":"total_conversion"}"#,
    )
    .expect("write tc-a manifest");
    fs::write(
        tc_b.join("mod.json"),
        r#"{"schema_version":1,"id":"tc-b","name":"TC B","version":"1.0.0","kind":"total_conversion"}"#,
    )
    .expect("write tc-b manifest");

    let overlay = tmp.path().join("ov");
    fs::create_dir_all(overlay.join("patches")).expect("create ov");
    fs::write(
        overlay.join("mod.json"),
        r#"{"schema_version":1,"id":"ov","name":"Ov","version":"1.0.0","kind":"overlay"}"#,
    )
    .expect("write ov manifest");

    // Overlay before root is rejected.
    let err = match load_pack_stack(&[overlay.clone(), base_b.clone()]) {
        Ok(_) => panic!("overlay before root must be rejected"),
        Err(err) => err,
    };
    assert!(
        err.contains("root pack first"),
        "expected root-first error, got: {err}"
    );

    // Two built-in roots are rejected.
    let err = match load_pack_stack(&[base_a, base_b.clone()]) {
        Ok(_) => panic!("two built-in roots must be rejected"),
        Err(err) => err,
    };
    assert!(
        err.contains("only one root pack"),
        "expected single-root error, got: {err}"
    );

    // Two total conversions are rejected.
    let err = match load_pack_stack(&[tc_a.clone(), tc_b]) {
        Ok(_) => panic!("two total conversions must be rejected"),
        Err(err) => err,
    };
    assert!(
        err.contains("only one root pack"),
        "expected single-root error, got: {err}"
    );

    // Total conversion followed by sandbox is rejected.
    let err = match load_pack_stack(&[tc_a, base_b]) {
        Ok(_) => panic!("tc followed by sandbox must be rejected"),
        Err(err) => err,
    };
    assert!(
        err.contains("only one root pack"),
        "expected single-root error, got: {err}"
    );
}

#[test]
fn invalid_installed_base_root_surfaces_error_instead_of_silently_falling_back() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let sandbox_copy = tmp.path().join("packs/sandbox");
    copy_dir_recursive(&sandbox_pack_dir(), &sandbox_copy);
    let broken_base = tmp.path().join("packs/base");
    fs::create_dir_all(&broken_base).expect("create broken base");
    fs::write(broken_base.join("mod.json"), "{ invalid json").expect("write malformed manifest");

    let catalog = discover_pack_catalog_in(tmp.path());
    let err = invalid_installed_root_error(&catalog)
        .expect("malformed packs/base must surface an installed-root error");
    assert!(
        err.contains("packs/base"),
        "expected packs/base in error: {err}"
    );
}

#[test]
fn mods_only_cwd_keeps_searching_fallback_root_and_preserves_cwd_mods() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cwd = tmp.path().join("cwd");
    let exe_root = tmp.path().join("install");

    let cwd_mod = cwd.join("mods/cwd-year");
    fs::create_dir_all(cwd_mod.join("patches")).expect("create cwd mod");
    fs::write(
        cwd_mod.join("mod.json"),
        r#"{"schema_version":1,"id":"cwd-year","name":"CWD Year","version":"1.0.0","kind":"overlay"}"#,
    )
    .expect("write cwd mod manifest");
    fs::write(cwd_mod.join("patches/season.json"), r#"{"year": 1997}"#).expect("write patch");

    let install_sandbox = exe_root.join("packs/sandbox");
    copy_dir_recursive(&sandbox_pack_dir(), &install_sandbox);

    let mut catalog = discover_default_catalog_with_fallback(&cwd, &[exe_root]);
    assert!(catalog.default_root(None).is_some());
    let reserved = audible_reserved_roots();
    let plan = catalog.plan(&reserved, None, &[]);
    let loaded = load_catalog_plan(&mut catalog, &plan).expect("mount fallback root + cwd mod");
    assert_eq!(loaded.league.year, 1997);
}

#[test]
fn installed_root_with_wrong_kind_or_unclaimed_file_surfaces_error() {
    // Overlay placed at packs/base must fail installed-root validation.
    let tmp_ov = tempfile::tempdir().expect("tempdir");
    copy_dir_recursive(&sandbox_pack_dir(), &tmp_ov.path().join("packs/sandbox"));
    let base_ov = tmp_ov.path().join("packs/base");
    fs::create_dir_all(&base_ov).expect("create packs/base");
    fs::write(
        base_ov.join("mod.json"),
        r#"{"schema_version":1,"id":"not-a-base","name":"Wrong Kind","version":"1.0.0","kind":"overlay"}"#,
    )
    .expect("write overlay manifest");
    let cat_ov = discover_pack_catalog_in(tmp_ov.path());
    let err_ov = invalid_installed_root_error(&cat_ov)
        .expect("overlay at packs/base must surface an installed-root error");
    assert!(err_ov.contains("packs/base"), "err: {err_ov}");
    assert!(err_ov.contains("expected `base`"), "err: {err_ov}");

    // Total conversion placed at packs/base must fail installed-root validation.
    let tmp_tc = tempfile::tempdir().expect("tempdir");
    copy_dir_recursive(&sandbox_pack_dir(), &tmp_tc.path().join("packs/sandbox"));
    let base_tc = tmp_tc.path().join("packs/base");
    copy_dir_recursive(&sandbox_pack_dir(), &base_tc);
    fs::write(
        base_tc.join("mod.json"),
        r#"{"schema_version":1,"id":"tc-in-base","name":"TC In Base","version":"1.0.0","kind":"total_conversion"}"#,
    )
    .expect("write tc manifest");
    let cat_tc = discover_pack_catalog_in(tmp_tc.path());
    let err_tc = invalid_installed_root_error(&cat_tc)
        .expect("total_conversion at packs/base must surface an installed-root error");
    assert!(err_tc.contains("packs/base"), "err: {err_tc}");
    assert!(err_tc.contains("expected `base`"), "err: {err_tc}");

    // Unclaimed plain file at packs/base must fail installed-root validation.
    let tmp_file = tempfile::tempdir().expect("tempdir");
    copy_dir_recursive(&sandbox_pack_dir(), &tmp_file.path().join("packs/sandbox"));
    fs::write(tmp_file.path().join("packs/base"), b"not a pack dir")
        .expect("write plain file at packs/base");
    let cat_file = discover_pack_catalog_in(tmp_file.path());
    let err_file = invalid_installed_root_error(&cat_file)
        .expect("plain file at packs/base must surface an installed-root error");
    assert!(err_file.contains("packs/base"), "err: {err_file}");
}

#[cfg(unix)]
#[test]
fn unreadable_mod_in_cwd_does_not_block_fallback_root_and_preserves_incomplete_scan() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().expect("tempdir");
    let cwd = tmp.path().join("cwd");
    let exe_root = tmp.path().join("install");

    fs::create_dir_all(cwd.join("mods")).expect("create cwd/mods");
    symlink(
        tmp.path().join("missing-mod-target"),
        cwd.join("mods/broken-mod"),
    )
    .expect("create broken mod symlink");

    copy_dir_recursive(&sandbox_pack_dir(), &exe_root.join("packs/sandbox"));

    let mut catalog = discover_default_catalog_with_fallback(&cwd, &[exe_root]);
    assert!(
        invalid_installed_root_error(&catalog).is_none(),
        "broken mod under cwd/mods is not an installed-root error"
    );
    assert!(
        catalog.default_root(None).is_some(),
        "fallback root must still be discovered when cwd/mods has a broken symlink"
    );
    let scan = MigrationScan::from_catalog(&catalog);
    assert!(
        scan.gap().is_some(),
        "incomplete gap from cwd/mods must be preserved in combined catalog"
    );
    let reserved = audible_reserved_roots();
    let plan = catalog.plan(&reserved, None, &[]);
    let loaded = load_catalog_plan(&mut catalog, &plan).expect("mount fallback root");
    assert_eq!(loaded.league.pack_name, "Audible Sandbox League");
}

#[test]
fn explicit_pack_stack_rejects_repeated_canonical_pack_paths() {
    let sandbox = sandbox_pack_dir();
    let alias = sandbox.join(".");
    let err = match load_pack_stack(&[sandbox.clone(), alias]) {
        Ok(_) => panic!("repeated canonical pack path must be rejected"),
        Err(err) => err,
    };
    assert!(
        err.contains("more than once"),
        "expected duplicate explicit pack path error, got: {err}"
    );
}

#[test]
fn overlay_claiming_reserved_base_id_is_rejected_on_sandbox_only_install() {
    use kit_pack::resolver::{PlanError, PlanStatus};

    let tmp = tempfile::tempdir().expect("tempdir");
    copy_dir_recursive(&sandbox_pack_dir(), &tmp.path().join("packs/sandbox"));

    let impostor = tmp.path().join("mods/impostor");
    fs::create_dir_all(&impostor).expect("create impostor mod dir");
    fs::write(
        impostor.join("mod.json"),
        r#"{"schema_version":1,"id":"base","name":"Impostor Base","version":"1.0.0","kind":"overlay"}"#,
    )
    .expect("write impostor manifest");

    let mut catalog = discover_pack_catalog_in(tmp.path());
    let reserved = audible_reserved_roots();
    let plan = catalog.plan(&reserved, None, &[]);
    assert_eq!(plan.status, PlanStatus::Blocked);
    assert!(
        plan.errors
            .iter()
            .any(|e| matches!(e, PlanError::DuplicateId { id, .. } if id.as_str() == "base")),
        "expected DuplicateId for reserved `base`, got: {:?}",
        plan.errors
    );
    let err = match load_catalog_plan(&mut catalog, &plan) {
        Ok(_) => panic!("plan with reserved root id collision must fail to mount"),
        Err(err) => err,
    };
    assert!(
        err.contains("`base`"),
        "expected error mentioning `base`, got: {err}"
    );
}

#[cfg(unix)]
#[test]
fn unreadable_audio_file_preserves_fingerprint_error_while_playback_falls_back() {
    use audible_audio::{AudioRouter, ResolvedMusic};
    use audible_core::MusicTrack;
    use audible_schema::{AudioSettings, AudioSource};
    use std::os::unix::fs::PermissionsExt;

    fn minimal_pcm16_wav() -> Vec<u8> {
        let samples: [i16; 4] = [8000, -8000, 8000, -8000];
        let data_len = (samples.len() * 2) as u32;
        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            wav.extend_from_slice(&s.to_le_bytes());
        }
        wav
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let sandbox_copy = tmp.path().join("sandbox");
    copy_dir_recursive(&sandbox_pack_dir(), &sandbox_copy);

    let ov = tmp.path().join("audio-ov");
    fs::create_dir_all(ov.join("assets/audio/music")).expect("create audio ov");
    fs::write(
        ov.join("mod.json"),
        r#"{"schema_version":1,"id":"audio-ov","name":"Audio Ov","version":"1.0.0","kind":"overlay"}"#,
    )
    .expect("write ov manifest");
    let unreadable_ogg = ov.join("assets/audio/music/title.ogg");
    fs::write(&unreadable_ogg, b"not readable").expect("write ogg");
    let valid_wav = minimal_pcm16_wav();
    fs::write(ov.join("assets/audio/music/title.wav"), &valid_wav).expect("write wav");

    // Make preferred .ogg unreadable while .wav stays readable.
    fs::set_permissions(&unreadable_ogg, fs::Permissions::from_mode(0o000)).expect("chmod 000");

    let res = load_pack_stack(&[sandbox_copy, ov]);

    // Restore permissions before assertions so tempdir cleanup always succeeds.
    let loaded = res.expect("mount should succeed despite unreadable preferred audio");
    assert!(
        loaded.stack_fingerprint.is_err(),
        "fingerprint failure must be preserved explicitly, not discarded"
    );

    let settings = AudioSettings {
        source: AudioSource::ModOverride,
        ..AudioSettings::default()
    };
    let (resolved, warnings) = AudioRouter::resolve_music_with_warnings(
        Some(&loaded.content),
        MusicTrack::Title,
        None,
        &settings,
    );
    let _ = fs::set_permissions(&unreadable_ogg, fs::Permissions::from_mode(0o644));
    assert!(
        matches!(resolved, ResolvedMusic::External { .. }),
        "playback must fall back to readable .wav candidate"
    );
    assert!(
        warnings.iter().any(|w| w.contains("title.ogg")),
        "expected warning naming unreadable title.ogg, got: {warnings:?}"
    );

    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let host = GameHostState::from_loaded(loaded, StartupCondition::ValidExisting, store, None)
        .expect("build host state");
    assert!(host.stack_fingerprint().is_none());
    assert!(host.stack_fingerprint_error().is_some());
}
