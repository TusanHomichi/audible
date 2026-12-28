//! Targeted Round 2 regression tests covering:
//! - fail-closed mod-state persistence lock after failed loads (never clobbering disk),
//! - normal window-close `AppExit` flushing dirty mod state,
//! - single-owner executable authority checks rejecting mixed-author hook/script patches
//!   while allowing atomic `$replace` with `load_after`,
//! - atomic `install_declared_rules` rollback and error propagation from `GameHostState::from_loaded*`,
//! - zero-parameter `HookPhase::Register` predicate signatures across all 4 hook points,
//! - declarative predicate fault and emit failure diagnostics surfaced via `drain_warnings`, and
//! - headless `smoke` running the Phase 2 runtime and propagating install errors.

use std::fs;
use std::path::{Path, PathBuf};

use audible_client::game_host::{GameHostState, install_game_client};
use audible_client::league_load::load_pack_stack;
use audible_client::mod_runtime::{AudibleModRuntime, CAP_MOD_STATE_WRITE};
use audible_client::smoke::run_pack_smoke;
use audible_core::{GameScreen, Pad, StartStage, StartupCondition};
use audible_schema::AudibleSettings;
use bevy::input::InputPlugin;
use bevy::prelude::{App, AppExit, Assets, Font, Image, MinimalPlugins};
use kit_settings::{MigrationContext, Store};
use kit_state::StateKey;

fn sandbox_pack_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packs/sandbox")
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

fn write_overlay(dir: &Path, manifest_json: &str, files: &[(&str, &str)]) {
    fs::create_dir_all(dir).expect("create overlay dir");
    fs::write(dir.join("mod.json"), manifest_json).expect("write overlay mod.json");
    for (rel, body) in files {
        let target = dir.join(rel);
        fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
        fs::write(&target, body).expect("write overlay file");
    }
}

#[test]
fn failed_mod_state_load_locks_persistence_and_never_clobbers_existing_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    let saves_root = tmp.path().join("saves");
    make_base_copy(&base_dir);

    let mod_dir = tmp.path().join("lock-mod");
    write_overlay(
        &mod_dir,
        &format!(
            r#"{{"schema_version":1,"id":"lock-mod","name":"Lock Mod","version":"1.0.0","kind":"overlay","capabilities":["{CAP_MOD_STATE_WRITE}"]}}"#
        ),
        &[(
            "patches/rules/boot.json",
            r#"{
                "hooks": {
                    "boot": {
                        "hook": "match.on_play_start",
                        "phase": "register",
                        "command": "set_flag",
                        "key": "lock-mod:booted",
                        "flag": true
                    }
                }
            }"#,
        )],
    );

    // Pre-seed an unsupported future-schema mod state file in the isolated profile dir.
    let state_path = saves_root.join("mods/lock-mod/audible.mod_state.json");
    fs::create_dir_all(state_path.parent().unwrap()).expect("mkdir profile dir");
    let future_payload = br#"{"schema_version":999,"flags":{"lock-mod:precious":true},"vars":{}}"#;
    fs::write(&state_path, future_payload).expect("write future schema file");

    let loaded = load_pack_stack(&[base_dir, mod_dir]).expect("mount stack");
    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let mut host = GameHostState::from_loaded_with_saves_root(
        loaded,
        saves_root,
        StartupCondition::ValidExisting,
        store,
        None,
    )
    .expect("host constructs with locked mod state");

    assert!(
        host.mod_runtime().is_mod_state_locked(),
        "failed load must lock mod-state persistence fail-closed"
    );
    assert!(
        host.mod_runtime().is_mod_state_dirty(),
        "Register hook dirtied in-memory mod state"
    );
    assert!(
        host.flush_mod_state().is_err(),
        "flush_mod_state must refuse to overwrite locked save file"
    );
    host.flush_settings();

    // Exact on-disk bytes must remain completely untouched!
    let after = fs::read(&state_path).expect("read state file after flush");
    assert_eq!(after, future_payload);
}

#[test]
fn normal_window_close_app_exit_flushes_dirty_mod_state() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    let saves_root = tmp.path().join("saves");
    make_base_copy(&base_dir);

    let mod_dir = tmp.path().join("exit-mod");
    write_overlay(
        &mod_dir,
        &format!(
            r#"{{"schema_version":1,"id":"exit-mod","name":"Exit Mod","version":"1.0.0","kind":"overlay","capabilities":["{CAP_MOD_STATE_WRITE}"]}}"#
        ),
        &[(
            "patches/rules/boot.json",
            r#"{
                "hooks": {
                    "boot": {
                        "hook": "match.on_play_start",
                        "phase": "register",
                        "command": "set_flag",
                        "key": "exit-mod:saved_on_close",
                        "flag": true
                    }
                }
            }"#,
        )],
    );

    let loaded = load_pack_stack(&[base_dir, mod_dir]).expect("mount stack");
    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let host = GameHostState::from_loaded_with_saves_root(
        loaded,
        saves_root.clone(),
        StartupCondition::ValidExisting,
        store,
        None,
    )
    .expect("build host");

    let state_path = saves_root.join("mods/exit-mod/audible.mod_state.json");
    assert!(!state_path.exists());

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, InputPlugin))
        .init_resource::<Assets<Image>>()
        .init_resource::<Assets<Font>>();
    install_game_client(&mut app, host);
    app.update();
    assert!(!state_path.exists(), "not flushed yet before AppExit");

    // Simulate OS window close (AppExit::Success written without Ctrl+Q or max_frames).
    app.world_mut().write_message(AppExit::Success);
    app.update();

    assert!(
        state_path.is_file(),
        "AppExit in Last schedule must flush dirty mod state to {}",
        state_path.display()
    );
    let raw = fs::read_to_string(&state_path).expect("read flushed mod state");
    assert!(raw.contains("exit-mod:saved_on_close"));
}

#[test]
fn mixed_author_executable_hook_and_script_patches_rejected_while_atomic_replace_succeeds() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);
    fs::create_dir_all(base_dir.join("rules")).expect("mkdir rules");
    fs::write(
        base_dir.join("rules/shared.json"),
        r#"{
            "hooks": {
                "h1": {
                    "hook": "match.on_play_start",
                    "phase": "after",
                    "priority": 1,
                    "command": "award_bonus_points",
                    "side": "away",
                    "points": 5
                }
            },
            "scripts": {
                "s1": {
                    "steps": [
                        { "op": "wait_ticks", "ticks": 5 }
                    ]
                }
            }
        }"#,
    )
    .expect("write shared rules");

    // 1. Mixed-author hook patch: mod-a defines h1 (with payload), mod-b only tweaks priority.
    let mod_a = tmp.path().join("mod-a");
    write_overlay(
        &mod_a,
        r#"{"schema_version":1,"id":"mod-a","name":"A","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "patches/rules/shared.json",
            r#"{
                "hooks": {
                    "h1": {
                        "$replace": {
                            "hook": "match.on_play_start",
                            "phase": "after",
                            "priority": 2,
                            "command": "award_bonus_points",
                            "side": "away",
                            "points": 6
                        }
                    }
                }
            }"#,
        )],
    );
    let mod_b_partial = tmp.path().join("mod-b-partial");
    write_overlay(
        &mod_b_partial,
        r#"{"schema_version":1,"id":"mod-b","name":"B","version":"1.0.0","kind":"overlay","load_after":["mod-a"]}"#,
        &[(
            "patches/rules/shared.json",
            r#"{"hooks": {"h1": {"priority": 99}}}"#,
        )],
    );
    let err = match load_pack_stack(&[base_dir.clone(), mod_a.clone(), mod_b_partial]) {
        Ok(_) => panic!("mixed-author partial hook patch must be rejected"),
        Err(err) => err,
    };
    assert!(
        err.contains("mixed-author executable declaration `hooks/h1`"),
        "expected mixed-author hook error, got: {err}"
    );

    // 2. Mixed-author script patch: mod-c patches steps of base's s1 without $replace.
    let mod_c_partial = tmp.path().join("mod-c-partial");
    write_overlay(
        &mod_c_partial,
        r#"{"schema_version":1,"id":"mod-c","name":"C","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "patches/rules/shared.json",
            r#"{"scripts": {"s1": {"steps": [{"op": "wait_ticks", "ticks": 2}]}}}"#,
        )],
    );
    let err = match load_pack_stack(&[base_dir.clone(), mod_c_partial]) {
        Ok(_) => panic!("mixed-author partial script patch must be rejected"),
        Err(err) => err,
    };
    assert!(
        err.contains("mixed-author executable declaration `scripts/s1`"),
        "expected mixed-author script error, got: {err}"
    );

    // 3. Atomic $replace with load_after MUST succeed and be owned solely by mod-b!
    let mod_b_replace = tmp.path().join("mod-b-replace");
    write_overlay(
        &mod_b_replace,
        r#"{"schema_version":1,"id":"mod-b","name":"B","version":"1.0.0","kind":"overlay","load_after":["mod-a"]}"#,
        &[(
            "patches/rules/shared.json",
            r#"{
                "hooks": {
                    "h1": {
                        "$replace": {
                            "hook": "match.on_play_start",
                            "phase": "after",
                            "priority": 99,
                            "command": "play_sfx",
                            "sfx": "whistle"
                        }
                    }
                }
            }"#,
        )],
    );
    let loaded = load_pack_stack(&[base_dir, mod_a, mod_b_replace])
        .expect("atomic $replace with load_after must succeed");
    let h1 = loaded
        .rules
        .hooks()
        .iter()
        .find(|h| h.id == "h1")
        .expect("h1 present");
    assert_eq!(h1.layer, 2);
    assert_eq!(h1.pack.as_str(), "mod-b");
    assert_eq!(h1.priority, 99);
}

#[test]
fn install_declared_rules_is_atomic_and_host_propagates_errors() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    // Valid Register hook PLUS a script referencing an invalid SFX cue.
    let bad_mod = tmp.path().join("bad-script-mod");
    write_overlay(
        &bad_mod,
        &format!(
            r#"{{"schema_version":1,"id":"bad-script-mod","name":"Bad","version":"1.0.0","kind":"overlay","capabilities":["{CAP_MOD_STATE_WRITE}"]}}"#
        ),
        &[(
            "patches/rules/bad.json",
            r#"{
                "hooks": {
                    "boot": {
                        "hook": "match.on_play_start",
                        "phase": "register",
                        "command": "set_flag",
                        "key": "bad-script-mod:ran",
                        "flag": true
                    }
                },
                "scripts": {
                    "broken": {
                        "steps": [
                            { "op": "play_sfx", "sfx": "totally_nonexistent_sfx" }
                        ]
                    }
                }
            }"#,
        )],
    );

    let loaded = load_pack_stack(&[base_dir.clone(), bad_mod.clone()]).expect("schema mounts");
    let mut runtime = AudibleModRuntime::from_content(&loaded.content, loaded.pack_grants.clone())
        .expect("order graph");
    let err = runtime
        .install_declared_rules(&loaded.rules)
        .expect_err("invalid script SFX must fail install_declared_rules");
    assert!(err.contains("totally_nonexistent_sfx"), "got: {err}");

    // Atomic rollback: zero hooks installed, zero scripts spawned, Register never ran!
    assert_eq!(runtime.hook_point_count(), 0);
    assert_eq!(runtime.active_script_count(), 0);
    assert!(
        !runtime
            .mod_state()
            .flag(&StateKey::parse("bad-script-mod:ran").unwrap())
    );

    // Production host MUST propagate the error instead of swallowing it!
    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let host_err = match GameHostState::from_loaded_with_saves_root(
        loaded,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store,
        None,
    ) {
        Ok(_) => panic!("from_loaded_with_saves_root must propagate install_declared_rules error"),
        Err(err) => err,
    };
    assert!(
        host_err.contains("totally_nonexistent_sfx"),
        "got: {host_err}"
    );

    // Headless smoke MUST also propagate the error!
    let smoke_err = run_pack_smoke(&[base_dir, bad_mod])
        .expect_err("run_pack_smoke must propagate Phase 2 install errors");
    assert!(
        smoke_err.contains("totally_nonexistent_sfx"),
        "got: {smoke_err}"
    );
}

#[test]
fn register_hooks_use_zero_param_predicate_signature_across_all_hook_points() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    // 1. Register hooks with `when: "true"` on ALL 4 hook points must compile & run!
    let ok_mod = tmp.path().join("reg-all");
    write_overlay(
        &ok_mod,
        &format!(
            r#"{{"schema_version":1,"id":"reg-all","name":"Reg All","version":"1.0.0","kind":"overlay","capabilities":["{CAP_MOD_STATE_WRITE}"]}}"#
        ),
        &[(
            "patches/rules/reg.json",
            r#"{
                "hooks": {
                    "r_play_start": {
                        "hook": "match.on_play_start",
                        "phase": "register",
                        "when": "true",
                        "command": "set_flag",
                        "key": "reg-all:play_start",
                        "flag": true
                    },
                    "r_snap": {
                        "hook": "match.on_snap",
                        "phase": "register",
                        "when": "true",
                        "command": "set_flag",
                        "key": "reg-all:snap",
                        "flag": true
                    },
                    "r_play_end": {
                        "hook": "match.on_play_end",
                        "phase": "register",
                        "when": "1 + 1 == 2",
                        "command": "set_flag",
                        "key": "reg-all:play_end",
                        "flag": true
                    },
                    "r_score": {
                        "hook": "match.on_score",
                        "phase": "register",
                        "when": "true",
                        "command": "set_flag",
                        "key": "reg-all:score",
                        "flag": true
                    }
                }
            }"#,
        )],
    );

    let loaded = load_pack_stack(&[base_dir.clone(), ok_mod]).expect("mount reg-all");
    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let mut host = GameHostState::from_loaded_with_saves_root(
        loaded,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store,
        None,
    )
    .expect("host boots cleanly");
    for suffix in ["play_start", "snap", "play_end", "score"] {
        let key = StateKey::parse(&format!("reg-all:{suffix}")).unwrap();
        assert!(
            host.mod_runtime().mod_state().flag(&key),
            "register hook for {suffix} must have executed cleanly"
        );
    }
    assert!(
        host.mod_runtime_mut().drain_warnings().is_empty(),
        "zero warnings expected for valid register predicates"
    );

    // 2. Register hook referencing an event variable (e.g. `points`) must fail mount validation!
    let bad_reg = tmp.path().join("reg-bad-var");
    write_overlay(
        &bad_reg,
        r#"{"schema_version":1,"id":"reg-bad-var","name":"Bad Reg","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "patches/rules/reg.json",
            r#"{
                "hooks": {
                    "bad": {
                        "hook": "match.on_score",
                        "phase": "register",
                        "when": "points > 0",
                        "command": "none"
                    }
                }
            }"#,
        )],
    );
    let err = match load_pack_stack(&[base_dir, bad_reg]) {
        Ok(_) => panic!("register hook referencing event var `points` must fail mount validation"),
        Err(err) => err,
    };
    assert!(err.contains("points"), "got: {err}");
}

#[test]
fn declarative_hook_predicate_fault_and_emit_failure_surface_warnings() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    // Note: intentionally grant NO capabilities so `emit_banner` fails authorization!
    let fault_mod = tmp.path().join("hook-faults");
    write_overlay(
        &fault_mod,
        r#"{"schema_version":1,"id":"hook-faults","name":"Hook Faults","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "patches/rules/faults.json",
            r#"{
                "hooks": {
                    "div_zero": {
                        "hook": "match.on_play_start",
                        "phase": "after",
                        "when": "(10 / (down - 1)) > 0",
                        "command": "none"
                    },
                    "unauth_banner": {
                        "hook": "match.on_play_start",
                        "phase": "after",
                        "command": "emit_banner",
                        "title": "NOPE",
                        "detail": "DENIED",
                        "ticks": 20
                    }
                }
            }"#,
        )],
    );

    let loaded = load_pack_stack(&[base_dir, fault_mod]).expect("mount stack");
    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let mut host = GameHostState::from_loaded_with_saves_root(
        loaded,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store,
        None,
    )
    .expect("build host");

    // Advance into live match and first PlayStart (down == 1).
    let mut guard = 0usize;
    while host.session().startup().stage() != StartStage::Menu {
        let pad = match host.session().startup().stage() {
            StartStage::Intro | StartStage::Title if host.session().frame().is_multiple_of(2) => {
                Pad::START
            }
            _ => Pad::EMPTY,
        };
        host.step_and_tick(pad);
        guard += 1;
        assert!(guard < 500);
    }
    host.step_and_tick(Pad::A);
    host.step_and_tick(Pad::EMPTY);
    host.step_and_tick(Pad::A);
    host.step_and_tick(Pad::EMPTY);
    host.step_and_tick(Pad::START);
    assert!(matches!(host.session().screen(), GameScreen::Match { .. }));

    let mut warnings = Vec::new();
    for f in 0..500u32 {
        let pad = if f % 20 == 0 { Pad::A } else { Pad::RIGHT };
        host.step_and_tick(pad);
        warnings.extend(host.mod_runtime_mut().drain_warnings());
        if warnings.len() >= 2 {
            break;
        }
    }
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("div_zero") && w.contains("predicate fault")),
        "expected predicate fault warning, got: {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("unauth_banner") && w.contains("emit failed")),
        "expected emit failure warning, got: {warnings:?}"
    );
}

#[test]
fn headless_smoke_executes_valid_phase1_phase2_pack() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    let mod_dir = tmp.path().join("smoke-mod");
    write_overlay(
        &mod_dir,
        r#"{"schema_version":1,"id":"smoke-mod","name":"Smoke Mod","version":"1.0.0","kind":"overlay","capabilities":["mod_state.write","match.banner","audio.cue"]}"#,
        &[(
            "patches/rules/smoke.json",
            r#"{
                "formulas": {
                    "move.rating_to_speed_milli": { "expr": "190" }
                },
                "hooks": {
                    "boot": {
                        "hook": "match.on_play_start",
                        "phase": "register",
                        "when": "true",
                        "command": "set_flag",
                        "key": "smoke-mod:ready",
                        "flag": true
                    }
                },
                "scripts": {
                    "snap_cue": {
                        "steps": [
                            { "op": "wait_signal", "signal": "match.on_snap" },
                            { "op": "play_sfx", "sfx": "crowd_cheer" },
                            { "op": "emit_banner", "title": "SMOKE", "detail": "OK", "ticks": 15 }
                        ]
                    }
                }
            }"#,
        )],
    );

    let summary = run_pack_smoke(&[base_dir, mod_dir])
        .expect("headless smoke must succeed on valid Phase 1+2 pack");
    assert!(summary.frames_stepped > 700);
    assert!(summary.audio_events > 0);
    assert!(summary.lit_pixels > 0);
}
