//! End-to-end integration tests for Phase 1 (`kit-expr` gameplay formulas and
//! rule tables) and Phase 2 (`kit-runtime` hooks/providers/commands +
//! `kit-script` deterministic coroutines + `kit-state` sidecar) in Audible.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use audible_client::game_host::GameHostState;
use audible_client::league_load::load_pack_stack;
use audible_client::mod_runtime::{
    AudibleCommand, AudibleHookHandler, AudibleModRuntime, AudibleScriptOp, CAP_AUDIO_CUE,
    CAP_MATCH_BANNER, CAP_MATCH_SCORE, CAP_MOD_STATE_WRITE, CpuPlaycallOutcome,
    CpuPlaycallProvider, HOOK_PLAY_END, HOOK_PLAY_START, HOOK_SCORE, HOOK_SNAP, HookEmitError,
    PackMatchRules, SLOT_CPU_PLAYCALL, SpawnScriptError,
};
use audible_core::{
    AudioEvent, ControlMode, CpuPlayChoice, FrameBuffer, GameScreen, GameSession, MatchEvent,
    MatchPhase, MatchRules, MatchState, Pad, ScoreKind, SfxCue, StartStage, StartupCondition,
    TeamSide, VanillaRules,
};
use audible_schema::{AudibleSettings, CompiledRules};
use kit_expr::{CompileLimits, HostRegistry, Signature, ValTy, compile};
use kit_pack::manifest::PackId;
use kit_pack::saves::SaveScope;
use kit_runtime::{
    CommandError, HookError, HookId, HookMeta, HookPhase, HookRegistry, ProviderError,
    ProviderRegistry, ProviderSlotId, ProviderSource,
};
use kit_script::{Instr, ScriptProgram, ScriptVal, YieldKind};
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

fn advance_to_live_match(session: &mut GameSession) {
    let mut guard = 0usize;
    while session.startup().stage() != StartStage::Menu {
        let pad = match session.startup().stage() {
            StartStage::Intro | StartStage::Title if session.frame().is_multiple_of(2) => {
                Pad::START
            }
            _ => Pad::EMPTY,
        };
        session.step(pad);
        guard += 1;
        assert!(guard < 500, "startup did not reach Menu");
    }
    session.step(Pad::A);
    session.step(Pad::EMPTY);
    session.step(Pad::A);
    session.step(Pad::EMPTY);
    session.step(Pad::START);
    assert!(matches!(session.screen(), GameScreen::Match { .. }));
}

#[test]
fn unoverridden_rules_preserve_bit_for_bit_vanilla_simulation_parity() {
    let loaded = load_pack_stack(&[sandbox_pack_dir()]).expect("mount sandbox");
    assert!(loaded.rules.is_empty());

    // Independent pre-change golden vanilla expectations (do not defer to VanillaRules).
    let empty_pack_rules = PackMatchRules::new(Arc::new(CompiledRules::empty()));
    assert!((empty_pack_rules.rating_to_speed(6) - (0.095 + 0.06 * 0.085)).abs() < 1e-6);
    assert!((empty_pack_rules.rating_to_speed(50) - (0.095 + 0.50 * 0.085)).abs() < 1e-6);
    assert!((empty_pack_rules.rating_to_speed(100) - 0.180).abs() < 1e-6);
    assert_eq!(empty_pack_rules.break_tackle_chance(48, 32, false), 16);
    assert_eq!(empty_pack_rules.break_tackle_chance(48, 32, true), 30);
    assert_eq!(empty_pack_rules.break_tackle_chance(100, 0, true), 48);
    assert_eq!(empty_pack_rules.fumble_chance(64, 32), 4);
    assert_eq!(empty_pack_rules.fumble_chance(32, 64), 0);
    assert_eq!(empty_pack_rules.catch_chance(60, 80), 94);
    assert_eq!(empty_pack_rules.catch_chance(40, 40), 64);
    assert_eq!(empty_pack_rules.interception_chance(60), 45);
    assert_eq!(empty_pack_rules.interception_chance(100), 58);
    assert!((empty_pack_rules.field_goal_max_range(50) - 45.0).abs() < 1e-6);
    assert_eq!(empty_pack_rules.score_points(ScoreKind::Touchdown), 6);
    assert_eq!(empty_pack_rules.score_points(ScoreKind::FieldGoal), 3);
    assert_eq!(empty_pack_rules.score_points(ScoreKind::ExtraPoint), 1);
    assert_eq!(empty_pack_rules.score_points(ScoreKind::Safety), 2);

    let mut vanilla_session =
        GameSession::new(loaded.league.clone(), StartupCondition::ValidExisting);
    let empty_pack_rules: Arc<dyn MatchRules> = Arc::new(empty_pack_rules);
    let mut pack_session = GameSession::with_rules(
        loaded.league.clone(),
        StartupCondition::ValidExisting,
        empty_pack_rules,
    );

    advance_to_live_match(&mut vanilla_session);
    advance_to_live_match(&mut pack_session);

    for f in 0..600u32 {
        let pad = if f % 29 == 0 { Pad::A } else { Pad::RIGHT };
        vanilla_session.step(pad);
        pack_session.step(pad);
    }

    assert_eq!(vanilla_session.match_scores(), pack_session.match_scores());
    assert_eq!(
        vanilla_session.drain_audio_events(),
        pack_session.drain_audio_events()
    );

    let mut fb_a = FrameBuffer::new();
    let mut fb_b = FrameBuffer::new();
    vanilla_session.render(&mut fb_a);
    pack_session.render(&mut fb_b);
    assert_eq!(
        fb_a.as_rgb24(),
        fb_b.as_rgb24(),
        "unoverridden PackMatchRules must match VanillaRules bit-for-bit"
    );
}

#[test]
fn kit_expr_overlay_overrides_formulas_and_rule_tables_and_isolates_saves() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    let arcade_dir = tmp.path().join("arcade-rules");
    write_overlay(
        &arcade_dir,
        r#"{"schema_version":1,"id":"arcade-rules","name":"Arcade Rules","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "patches/rules/arcade.json",
            r#"{
                "formulas": {
                    "move.rating_to_speed_milli": { "expr": "220" },
                    "tackle.break_chance": { "expr": "if stiff_arm { 95 } else { 25 }" },
                    "tackle.fumble_chance": { "expr": "0" },
                    "pass.catch_chance": { "expr": "99" },
                    "pass.interception_chance": { "expr": "5" },
                    "kick.fg_max_range_tenths": { "expr": "650" },
                    "score.points": { "expr": "if kind == \"touchdown\" { 10 } else if kind == \"field_goal\" { 4 } else if kind == \"safety\" { 3 } else { 2 }" }
                },
                "rule_tables": {
                    "cpu.offense_play": [
                        { "id": "always_fg_4th", "priority": 100, "when": "down == 4", "value": "\"field_goal\"" },
                        { "id": "air_raid", "priority": 50, "when": "down <= 3", "value": "\"pass\"" }
                    ]
                }
            }"#,
        )],
    );

    let loaded = load_pack_stack(&[base_dir, arcade_dir]).expect("mount base + arcade rules");
    // Adding gameplay rules/*.json must isolate saves into a mod profile.
    assert_eq!(
        loaded.save_plan.scope,
        SaveScope::Profile {
            slug: "arcade-rules".to_owned()
        }
    );
    assert_eq!(loaded.rules.formula_count(), 7);
    assert!(loaded.rules.has_cpu_offense_table());

    let rules = loaded.match_rules();
    assert!((rules.rating_to_speed(50) - 0.220).abs() < 1e-6);
    assert_eq!(rules.break_tackle_chance(40, 60, true), 95);
    assert_eq!(rules.break_tackle_chance(40, 60, false), 25);
    assert_eq!(rules.fumble_chance(99, 10), 0);
    assert_eq!(rules.catch_chance(30, 30), 99);
    assert_eq!(rules.interception_chance(90), 5);
    assert!((rules.field_goal_max_range(50) - 65.0).abs() < 1e-6);
    assert_eq!(rules.score_points(ScoreKind::Touchdown), 10);
    assert_eq!(rules.score_points(ScoreKind::FieldGoal), 4);
    assert_eq!(rules.score_points(ScoreKind::ExtraPoint), 2);
    assert_eq!(rules.score_points(ScoreKind::Safety), 3);
    assert_eq!(
        rules.cpu_offense_choice(1, 10, 65, 20),
        CpuPlayChoice::Pass,
        "air_raid rule must force Pass on 1st down"
    );
    assert_eq!(
        rules.cpu_offense_choice(4, 15, 70, 20),
        CpuPlayChoice::FieldGoal,
        "always_fg_4th rule must force FieldGoal on 4th down"
    );

    // Run a real CPU-vs-CPU match with VanillaRules vs the mounted kit-expr
    // rules and prove simulation outcomes visibly diverge deterministically.
    let away = loaded.league.teams[0].clone();
    let home = loaded.league.teams[1].clone();
    let mut vanilla_match = MatchState::with_rules(
        &loaded.league,
        away.clone(),
        home.clone(),
        ControlMode::CpuVsCpu,
        42,
        Arc::new(VanillaRules),
    );
    let mut modded_match =
        MatchState::with_rules(&loaded.league, away, home, ControlMode::CpuVsCpu, 42, rules);

    let mut vanilla_audio = Vec::new();
    let mut modded_audio = Vec::new();
    let mut modded_snap_pass_count = 0usize;
    let mut modded_snap_run_count = 0usize;
    for _ in 0..1_800 {
        vanilla_match.step_two_player(Pad::EMPTY, Pad::EMPTY, &mut vanilla_audio);
        modded_match.step_two_player(Pad::EMPTY, Pad::EMPTY, &mut modded_audio);
        for ev in modded_match.drain_match_events() {
            if let MatchEvent::Snap { is_pass, .. } = ev {
                if is_pass {
                    modded_snap_pass_count += 1;
                } else {
                    modded_snap_run_count += 1;
                }
            }
        }
    }
    assert!(
        modded_snap_pass_count > 0 && modded_snap_run_count == 0,
        "air_raid rule table must make every CPU scrimmage snap a pass play (pass={modded_snap_pass_count}, run={modded_snap_run_count})"
    );
    assert!(
        vanilla_match.away_stats != modded_match.away_stats
            || vanilla_match.home_stats != modded_match.home_stats
            || (vanilla_match.los_x - modded_match.los_x).abs() > 0.01,
        "overridden speed/break-tackle/playcall rules must measurably change match simulation"
    );
}

#[test]
fn invalid_formula_and_rule_table_overrides_fail_closed_at_mount() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    let cases = [
        (
            "bad-syntax",
            r#"{"formulas": {"move.rating_to_speed_milli": {"expr": "rating +"}}}"#,
            "bad-syntax",
        ),
        (
            "bad-type",
            r#"{"formulas": {"move.rating_to_speed_milli": {"expr": "rating > 50"}}}"#,
            "bad-type",
        ),
        (
            "unknown-slot",
            r#"{"formulas": {"move.unknown_slot": {"expr": "100"}}}"#,
            "unknown-slot",
        ),
        (
            "unknown-table",
            r#"{"rule_tables": {"cpu.unknown": [{"priority": 1, "value": "\"run\""}]}}"#,
            "unknown-table",
        ),
        (
            "bad-when-type",
            r#"{"rule_tables": {"cpu.offense_play": [{"priority": 1, "when": "down + 1", "value": "\"pass\""}]}}"#,
            "bad-when-type",
        ),
        (
            "bad-static-cpu-action",
            r#"{"rule_tables": {"cpu.offense_play": [{"id": "typo", "priority": 1, "value": "\"turbo_blitz\""}]}}"#,
            "turbo_blitz",
        ),
        (
            "mutating-observe-hook",
            r#"{"hooks": {"bad_obs": {"hook": "match.on_play_start", "phase": "observe", "command": "set_flag", "key": "mutating-observe-hook:x", "flag": true}}}"#,
            "read-only",
        ),
    ];

    for (id, rules_json, expected_blame) in cases {
        let ov = tmp.path().join(id);
        let manifest = format!(
            r#"{{"schema_version":1,"id":"{id}","name":"{id}","version":"1.0.0","kind":"overlay"}}"#
        );
        write_overlay(&ov, &manifest, &[("patches/rules/bad.json", rules_json)]);
        let err = match load_pack_stack(&[base_dir.clone(), ov]) {
            Ok(_) => panic!("case `{id}` must fail mount"),
            Err(err) => err,
        };
        assert!(
            err.contains(expected_blame),
            "case `{id}` should blame `{expected_blame}`, got: {err}"
        );
    }
}

#[test]
fn cross_file_formula_conflicts_require_explicit_load_after_ordering() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    let mod_a = tmp.path().join("mod-a");
    write_overlay(
        &mod_a,
        r#"{"schema_version":1,"id":"mod-a","name":"A","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "patches/rules/a.json",
            r#"{"formulas": {"move.rating_to_speed_milli": {"expr": "220"}}}"#,
        )],
    );

    let mod_b_unordered = tmp.path().join("mod-b-unordered");
    write_overlay(
        &mod_b_unordered,
        r#"{"schema_version":1,"id":"mod-b","name":"B","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "patches/rules/b.json",
            r#"{"formulas": {"move.rating_to_speed_milli": {"expr": "310"}}}"#,
        )],
    );
    let err = match load_pack_stack(&[base_dir.clone(), mod_a.clone(), mod_b_unordered]) {
        Ok(_) => panic!("unordered cross-file formula conflict must fail mount"),
        Err(err) => err,
    };
    assert!(
        err.contains("formula:move.rating_to_speed_milli"),
        "expected semantic conflict naming formula slot, got: {err}"
    );

    // Ordering mod-b after mod-a resolves cleanly and mod-b wins.
    let mod_b_ordered = tmp.path().join("mod-b-ordered");
    write_overlay(
        &mod_b_ordered,
        r#"{"schema_version":1,"id":"mod-b","name":"B","version":"1.0.0","kind":"overlay","load_after":["mod-a"]}"#,
        &[(
            "patches/rules/b.json",
            r#"{"formulas": {"move.rating_to_speed_milli": {"expr": "310"}}}"#,
        )],
    );
    let loaded =
        load_pack_stack(&[base_dir, mod_a, mod_b_ordered]).expect("ordered overlays mount cleanly");
    assert_eq!(loaded.rules.eval_speed_milli(50), Ok(Some(310)));
}

#[test]
fn runtime_hooks_providers_and_capability_gated_commands_enforce_order_and_isolation() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    let mod_a_dir = tmp.path().join("mod-a");
    write_overlay(
        &mod_a_dir,
        &format!(
            r#"{{"schema_version":1,"id":"mod-a","name":"A","version":"1.0.0","kind":"overlay","capabilities":["{CAP_MOD_STATE_WRITE}","{CAP_MATCH_SCORE}","{CAP_AUDIO_CUE}","{CAP_MATCH_BANNER}"]}}"#
        ),
        &[],
    );
    let mod_b_unordered_dir = tmp.path().join("mod-b-unordered");
    write_overlay(
        &mod_b_unordered_dir,
        r#"{"schema_version":1,"id":"mod-b","name":"B","version":"1.0.0","kind":"overlay"}"#,
        &[],
    );

    // 1. Unordered overlays registering Replace hooks or exclusive providers MUST conflict.
    let loaded_unordered =
        load_pack_stack(&[base_dir.clone(), mod_a_dir.clone(), mod_b_unordered_dir])
            .expect("mount unordered packs");
    let runtime_unordered =
        AudibleModRuntime::from_content(&loaded_unordered.content, loaded_unordered.pack_grants)
            .expect("order graph");

    let play_start = HookId::new(HOOK_PLAY_START).unwrap();
    let noop = AudibleHookHandler(Arc::new(|_, _| {}));
    let mut hb = HookRegistry::builder();
    hb.register(
        play_start.clone(),
        HookMeta {
            layer: 1,
            pack: PackId::new("mod-a").unwrap(),
            handler_id: "a_replace".to_owned(),
            phase: HookPhase::Replace,
            priority: 0,
        },
        noop.clone(),
    );
    hb.register(
        play_start.clone(),
        HookMeta {
            layer: 2,
            pack: PackId::new("mod-b").unwrap(),
            handler_id: "b_replace".to_owned(),
            phase: HookPhase::Replace,
            priority: 0,
        },
        noop.clone(),
    );
    let hook_errs = runtime_unordered
        .build_hooks(hb)
        .expect_err("unordered Replace hooks must fail");
    assert!(
        hook_errs
            .iter()
            .any(|e| matches!(e, HookError::UnorderedReplaceConflict(_))),
        "expected HookError::UnorderedReplaceConflict, got: {hook_errs:?}"
    );

    let playcall_slot = ProviderSlotId::new(SLOT_CPU_PLAYCALL).unwrap();
    let mut pb = ProviderRegistry::builder();
    pb.register(
        playcall_slot.clone(),
        ProviderSource {
            layer: 1,
            pack: PackId::new("mod-a").unwrap(),
            provider_id: "a_ai".to_owned(),
        },
        CpuPlaycallProvider(Arc::new(|_, _, _, _| {
            CpuPlaycallOutcome::Choose(CpuPlayChoice::Run)
        })),
    );
    pb.register(
        playcall_slot.clone(),
        ProviderSource {
            layer: 2,
            pack: PackId::new("mod-b").unwrap(),
            provider_id: "b_ai".to_owned(),
        },
        CpuPlaycallProvider(Arc::new(|_, _, _, _| {
            CpuPlaycallOutcome::Choose(CpuPlayChoice::Pass)
        })),
    );
    let prov_errs = runtime_unordered
        .build_providers(pb)
        .expect_err("unordered providers must fail");
    assert!(
        prov_errs
            .iter()
            .any(|e| matches!(e, ProviderError::UnorderedConflict(_))),
        "expected ProviderError::UnorderedConflict, got: {prov_errs:?}"
    );

    // 2. Ordering mod-b with load_after: ["mod-a"] resolves both Replace hooks and providers,
    //    and enforces capability + <pack_id>: namespace checks during live MatchEvent dispatch.
    let mod_b_ordered_dir = tmp.path().join("mod-b-ordered");
    write_overlay(
        &mod_b_ordered_dir,
        &format!(
            r#"{{"schema_version":1,"id":"mod-b","name":"B","version":"1.0.0","kind":"overlay","load_after":["mod-a"],"capabilities":["{CAP_MOD_STATE_WRITE}"]}}"#
        ),
        &[],
    );
    let loaded_ordered =
        load_pack_stack(&[base_dir, mod_a_dir, mod_b_ordered_dir]).expect("mount ordered packs");
    let mut runtime = AudibleModRuntime::from_content(
        &loaded_ordered.content,
        loaded_ordered.pack_grants.clone(),
    )
    .expect("order graph");

    let trace: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let observe_emit_err: Arc<Mutex<Option<HookEmitError>>> = Arc::new(Mutex::new(None));
    let foreign_err: Arc<Mutex<Option<HookEmitError>>> = Arc::new(Mutex::new(None));
    let missing_cap_err: Arc<Mutex<Option<HookEmitError>>> = Arc::new(Mutex::new(None));

    let mut hb2 = HookRegistry::builder();
    let t_obs = Arc::clone(&trace);
    let obs_err = Arc::clone(&observe_emit_err);
    hb2.register(
        play_start.clone(),
        HookMeta {
            layer: 1,
            pack: PackId::new("mod-a").unwrap(),
            handler_id: "a_observe".to_owned(),
            phase: HookPhase::Observe,
            priority: 10,
        },
        AudibleHookHandler(Arc::new(move |_, ctx| {
            t_obs.lock().unwrap().push("observe:a");
            assert_eq!(ctx.phase(), HookPhase::Observe);
            assert_eq!(ctx.owner().as_str(), "mod-a");
            // Observe is strictly read-only: emitting a command MUST fail!
            *obs_err.lock().unwrap() = ctx
                .emit(AudibleCommand::SetFlag {
                    key: "mod-a:illegal_observe_write".to_owned(),
                    value: true,
                })
                .err();
        })),
    );
    let t_bef = Arc::clone(&trace);
    hb2.register(
        play_start.clone(),
        HookMeta {
            layer: 1,
            pack: PackId::new("mod-a").unwrap(),
            handler_id: "a_before".to_owned(),
            phase: HookPhase::Before,
            priority: 10,
        },
        AudibleHookHandler(Arc::new(move |_, ctx| {
            t_bef.lock().unwrap().push("before:a");
            ctx.emit(AudibleCommand::SetFlag {
                key: "mod-a:play_started".to_owned(),
                value: true,
            })
            .expect("mod-a owns mod-a: namespace and holds mod_state.write");
            ctx.emit(AudibleCommand::AwardBonusPoints {
                side: TeamSide::Away,
                points: 2,
            })
            .expect("mod-a holds match.score");
            ctx.emit(AudibleCommand::PlaySfx(SfxCue::FirstDown))
                .expect("mod-a holds audio.cue");
        })),
    );
    hb2.register(
        play_start.clone(),
        HookMeta {
            layer: 1,
            pack: PackId::new("mod-a").unwrap(),
            handler_id: "a_replace".to_owned(),
            phase: HookPhase::Replace,
            priority: 0,
        },
        noop,
    );
    let t_rep = Arc::clone(&trace);
    let f_err = Arc::clone(&foreign_err);
    let m_err = Arc::clone(&missing_cap_err);
    hb2.register(
        play_start.clone(),
        HookMeta {
            layer: 2,
            pack: PackId::new("mod-b").unwrap(),
            handler_id: "b_replace".to_owned(),
            phase: HookPhase::Replace,
            priority: 0,
        },
        AudibleHookHandler(Arc::new(move |_, ctx| {
            t_rep.lock().unwrap().push("replace:b");
            // mod-b holds mod_state.write, but MUST NOT write mod-a's namespace!
            *f_err.lock().unwrap() = ctx
                .emit(AudibleCommand::SetFlag {
                    key: "mod-a:hijacked".to_owned(),
                    value: true,
                })
                .err();
            // mod-b does NOT hold match.score!
            *m_err.lock().unwrap() = ctx
                .emit(AudibleCommand::AwardBonusPoints {
                    side: TeamSide::Home,
                    points: 5,
                })
                .err();
            // mod-b CAN write its own namespace!
            ctx.emit(AudibleCommand::SetVar {
                key: "mod-b:snaps_seen".to_owned(),
                value: 1,
            })
            .expect("mod-b owns mod-b: namespace");
        })),
    );

    let hooks = runtime.build_hooks(hb2).expect("ordered hooks build");
    assert_eq!(
        hooks.replace_for(&play_start).unwrap().meta.pack.as_str(),
        "mod-b"
    );
    runtime.set_hooks(hooks);

    let mut pb2 = ProviderRegistry::builder();
    pb2.register(
        playcall_slot.clone(),
        ProviderSource {
            layer: 1,
            pack: PackId::new("mod-a").unwrap(),
            provider_id: "a_ai".to_owned(),
        },
        CpuPlaycallProvider(Arc::new(|_, _, _, _| {
            CpuPlaycallOutcome::Choose(CpuPlayChoice::Run)
        })),
    );
    pb2.register(
        playcall_slot,
        ProviderSource {
            layer: 2,
            pack: PackId::new("mod-b").unwrap(),
            provider_id: "b_ai".to_owned(),
        },
        CpuPlaycallProvider(Arc::new(|_, _, _, _| {
            CpuPlaycallOutcome::Choose(CpuPlayChoice::Pass)
        })),
    );
    let providers = runtime
        .build_providers(pb2)
        .expect("ordered providers build");
    runtime.set_providers(providers);
    let rules_with_provider = PackMatchRules::new(Arc::new(loaded_ordered.rules.clone()))
        .with_cpu_playcall(runtime.cpu_playcall_provider());
    assert_eq!(
        rules_with_provider.cpu_offense_choice(1, 10, 50, 10),
        CpuPlayChoice::Pass
    );

    // Drive a live GameSession until a PlayStart event fires, ticking runtime each frame.
    let mut session = GameSession::with_rules(
        loaded_ordered.league,
        StartupCondition::ValidExisting,
        Arc::new(rules_with_provider),
    );
    advance_to_live_match(&mut session);
    let mut saw_hook = false;
    for f in 0..500u32 {
        let pad = if f % 20 == 0 { Pad::A } else { Pad::RIGHT };
        session.step(pad);
        runtime.on_tick(&mut session);
        if !trace.lock().unwrap().is_empty() {
            saw_hook = true;
            break;
        }
    }
    assert!(saw_hook, "expected match.on_play_start hook to fire");
    assert_eq!(
        *trace.lock().unwrap(),
        vec!["observe:a", "before:a", "replace:b"]
    );
    assert_eq!(
        *observe_emit_err.lock().unwrap(),
        Some(HookEmitError::ObservePhaseForbidden)
    );
    assert!(
        matches!(
            *foreign_err.lock().unwrap(),
            Some(HookEmitError::Command(
                CommandError::ForeignNamespace { .. }
            ))
        ),
        "expected ForeignNamespace, got: {:?}",
        *foreign_err.lock().unwrap()
    );
    assert!(
        matches!(
            *missing_cap_err.lock().unwrap(),
            Some(HookEmitError::Command(
                CommandError::MissingCapability { .. }
            ))
        ),
        "expected MissingCapability, got: {:?}",
        *missing_cap_err.lock().unwrap()
    );

    // Verify authorized commands committed onto ModStateFile and GameSession.
    let key_a = StateKey::parse("mod-a:play_started").unwrap();
    let key_b = StateKey::parse("mod-b:snaps_seen").unwrap();
    let key_hijack = StateKey::parse("mod-a:hijacked").unwrap();
    assert!(runtime.mod_state().flag(&key_a));
    assert!(!runtime.mod_state().flag(&key_hijack));
    assert_eq!(runtime.mod_state().var(&key_b), 1);
    let (away_score, home_score) = session.match_scores().expect("active match");
    assert_eq!(away_score, 2, "mod-a bonus points committed");
    assert_eq!(home_score, 0, "mod-b unauthorized bonus points rejected");
    assert!(
        session
            .drain_audio_events()
            .contains(&AudioEvent::PlaySfx(SfxCue::FirstDown)),
        "mod-a PlaySfx command committed"
    );
}

#[test]
fn kit_script_coroutines_run_across_ticks_with_authoritative_isolation() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    let mod_a_dir = tmp.path().join("mod-a");
    write_overlay(
        &mod_a_dir,
        &format!(
            r#"{{"schema_version":1,"id":"mod-a","name":"A","version":"1.0.0","kind":"overlay","capabilities":["{CAP_MOD_STATE_WRITE}","{CAP_MATCH_SCORE}","{CAP_AUDIO_CUE}","{CAP_MATCH_BANNER}"]}}"#
        ),
        &[],
    );
    let mod_b_dir = tmp.path().join("mod-b");
    write_overlay(
        &mod_b_dir,
        r#"{"schema_version":1,"id":"mod-b","name":"B","version":"1.0.0","kind":"overlay","load_after":["mod-a"]}"#,
        &[],
    );

    let loaded = load_pack_stack(&[base_dir, mod_a_dir, mod_b_dir]).expect("mount stack");
    let settings_store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let mut host = GameHostState::from_loaded(
        loaded,
        StartupCondition::ValidExisting,
        settings_store,
        None,
    )
    .expect("build host state");

    // Coroutine A (mod-a): evaluates a kit-expr, writes mod-a:script_armed,
    // waits for `match.on_snap`, reads away score, awards +3 bonus points, and plays Cheer SFX.
    let bonus_expr = compile(
        "base_bonus + 1",
        &Signature::new(ValTy::Int).param("base_bonus", ValTy::Int),
        &HostRegistry::new(),
        &CompileLimits::default(),
    )
    .expect("compile expr");
    let prog_a = Arc::new(ScriptProgram::new(
        1,
        vec![bonus_expr],
        vec![
            Instr::Push(ScriptVal::Bool(true)),
            Instr::WriteFlag("mod-a:script_armed".to_owned()),
            Instr::Yield(YieldKind::WaitSignal(HOOK_SNAP.to_owned())),
            Instr::Pop, // discard signal payload
            Instr::Push(ScriptVal::str("away")),
            Instr::HostCall {
                op: AudibleScriptOp::ReadScore,
                arity: 1,
                step_cost: 1,
            },
            Instr::StoreLocal(0),
            Instr::Push(ScriptVal::str("away")),
            Instr::Push(ScriptVal::Int(2)),
            Instr::EvalExpr {
                expr_index: 0,
                arg_count: 1,
            },
            Instr::HostCall {
                op: AudibleScriptOp::AwardBonusPoints,
                arity: 2,
                step_cost: 1,
            },
            Instr::Pop,
            Instr::Push(ScriptVal::str("crowd_cheer")),
            Instr::HostCall {
                op: AudibleScriptOp::PlaySfx,
                arity: 1,
                step_cost: 1,
            },
            Instr::Pop,
            Instr::LoadLocal(0),
            Instr::WriteVar("mod-a:score_before_bonus".to_owned()),
            Instr::Halt,
        ],
    ));

    // Coroutine B (mod-b, NO capabilities): tries to spoof mod-a's flag -> must fault without
    // disrupting Coroutine A!
    let prog_b_spoof = Arc::new(ScriptProgram::new(
        0,
        vec![],
        vec![
            Instr::Push(ScriptVal::Bool(true)),
            Instr::WriteFlag("mod-a:script_armed".to_owned()),
            Instr::Halt,
        ],
    ));

    // Spawning a script with mismatched (layer, owner) MUST be rejected!
    let spoof_owner_err = host
        .mod_runtime_mut()
        .spawn_script(2, PackId::new("mod-a").unwrap(), Arc::clone(&prog_b_spoof))
        .expect_err("mismatched layer/owner must be rejected");
    assert!(matches!(
        spoof_owner_err,
        SpawnScriptError::InvalidOwner { layer: 2, .. }
    ));

    host.mod_runtime_mut()
        .spawn_script(1, PackId::new("mod-a").unwrap(), prog_a)
        .expect("spawn mod-a script");
    host.mod_runtime_mut()
        .spawn_script(2, PackId::new("mod-b").unwrap(), prog_b_spoof)
        .expect("spawn mod-b script");

    // Verify all 4 hook constants are valid HookIds.
    for id in [HOOK_PLAY_START, HOOK_SNAP, HOOK_PLAY_END, HOOK_SCORE] {
        assert!(HookId::new(id).is_ok(), "invalid hook id {id}");
    }

    // Drive a fresh match directly so we tick host's session + mod_runtime deterministically.
    let mut session = GameSession::new(
        host.session().league().clone(),
        StartupCondition::ValidExisting,
    );
    advance_to_live_match(&mut session);

    // Tick 1: mod-a sets flag and yields on HOOK_SNAP; mod-b faults on missing capability.
    host.mod_runtime_mut().on_tick(&mut session);
    let warnings = host.mod_runtime_mut().drain_warnings();
    assert_eq!(warnings.len(), 1, "expected 1 fault warning: {warnings:?}");
    assert!(
        warnings[0].contains("mod-b") && warnings[0].contains(CAP_MOD_STATE_WRITE),
        "expected mod-b capability fault, got: {}",
        warnings[0]
    );
    assert!(
        host.mod_runtime()
            .mod_state()
            .flag(&StateKey::parse("mod-a:script_armed").unwrap())
    );

    // Advance match until a real snap occurs, waking Coroutine A via `match.on_snap`.
    let mut woke = false;
    for f in 0..600u32 {
        let pad = if f % 20 == 0 { Pad::A } else { Pad::RIGHT };
        session.step(pad);
        host.mod_runtime_mut().on_tick(&mut session);
        if session.match_scores().is_some_and(|(a, _)| a >= 3) {
            woke = true;
            break;
        }
    }
    assert!(
        woke,
        "expected mod-a coroutine to wake on snap and award +3 bonus points"
    );
    assert!(
        host.mod_runtime_mut().drain_warnings().is_empty(),
        "mod-a coroutine should complete with zero warnings"
    );
    assert!(
        session
            .drain_audio_events()
            .contains(&AudioEvent::PlaySfx(SfxCue::CrowdCheer))
    );

    // Also confirm MatchPhase is reachable and session stayed consistent.
    if let GameScreen::Match { state, .. } = session.screen() {
        assert!(!matches!(state.phase, MatchPhase::FinalScore));
    }
}
