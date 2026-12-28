//! Targeted Round 1 regression tests covering per-slot ledger provenance,
//! non-intrusive mod banners while paused in PlayCall (zero RNG clobber),
//! u16 score saturation, runtime formula/rule diagnostics, 5-phase hook
//! contracts (`Observe`/`Register`/`Before` veto), declarative production
//! host wiring (`GameHostState::from_loaded_with_saves_root`), shared
//! provider updates, and isolated `ModStateFile` persistence round-trips.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use audible_client::game_host::GameHostState;
use audible_client::league_load::load_pack_stack;
use audible_client::mod_runtime::{
    AudibleCommand, AudibleHookHandler, AudibleModRuntime, CAP_AUDIO_CUE, CAP_MATCH_BANNER,
    CAP_MATCH_SCORE, CAP_MOD_STATE_WRITE, CpuPlaycallOutcome, CpuPlaycallProvider, HOOK_PLAY_START,
    HookEmitError, PackMatchRules, SLOT_CPU_PLAYCALL,
};
use audible_core::{
    AudioEvent, ControlMode, CpuPlayChoice, FrameBuffer, GameScreen, GameSession, MatchEvent,
    MatchPhase, MatchRules, MatchState, Pad, SfxCue, StartStage, StartupCondition, TeamSide,
};
use audible_schema::AudibleSettings;
use kit_pack::manifest::PackId;
use kit_pack::saves::SaveScope;
use kit_runtime::{
    HookId, HookMeta, HookPhase, HookRegistry, ProviderRegistry, ProviderSlotId, ProviderSource,
};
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

fn advance_host_to_live_match(host: &mut GameHostState) {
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
        assert!(guard < 500, "startup did not reach Menu");
    }
    host.step_and_tick(Pad::A);
    host.step_and_tick(Pad::EMPTY);
    host.step_and_tick(Pad::A);
    host.step_and_tick(Pad::EMPTY);
    host.step_and_tick(Pad::START);
    assert!(matches!(host.session().screen(), GameScreen::Match { .. }));
}

#[test]
fn per_slot_ledger_provenance_tracks_individual_formulas_in_shared_rules_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);
    // Root supplies shared rules/gameplay.json with empty formulas table.
    fs::create_dir_all(base_dir.join("rules")).expect("create rules dir");
    fs::write(
        base_dir.join("rules/gameplay.json"),
        r#"{"formulas": {"move.rating_to_speed_milli": {"expr": "150"}, "tackle.fumble_chance": {"expr": "2"}}}"#,
    )
    .expect("write base gameplay rules");

    // 1. Disjoint formulas in the SAME rules/gameplay.json file across unordered
    //    overlays MUST compose cleanly with zero false conflict.
    let mod_a = tmp.path().join("mod-a");
    write_overlay(
        &mod_a,
        r#"{"schema_version":1,"id":"mod-a","name":"A","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "patches/rules/gameplay.json",
            r#"{"formulas": {"move.rating_to_speed_milli": {"expr": "210"}}}"#,
        )],
    );
    let mod_b = tmp.path().join("mod-b");
    write_overlay(
        &mod_b,
        r#"{"schema_version":1,"id":"mod-b","name":"B","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "patches/rules/gameplay.json",
            r#"{"formulas": {"tackle.fumble_chance": {"expr": "0"}}}"#,
        )],
    );

    let loaded = load_pack_stack(&[base_dir.clone(), mod_a.clone(), mod_b.clone()])
        .expect("disjoint formula slots in shared rules/gameplay.json must not conflict");
    assert_eq!(loaded.rules.eval_speed_milli(50), Ok(Some(210)));
    assert_eq!(loaded.rules.eval_fumble_chance(80, 20), Ok(Some(0)));

    // 2. Unrelated patch in mod-b MUST NOT steal provenance of mod-a's
    //    `move.rating_to_speed_milli`: an overlay mod-c declaring load_after ONLY
    //    on mod-b (NOT mod-a) that rewrites `move.rating_to_speed_milli` in another
    //    file MUST still be rejected as an unordered conflict against mod-a!
    let mod_c = tmp.path().join("mod-c");
    write_overlay(
        &mod_c,
        r#"{"schema_version":1,"id":"mod-c","name":"C","version":"1.0.0","kind":"overlay","load_after":["mod-b"]}"#,
        &[(
            "patches/rules/other.json",
            r#"{"formulas": {"move.rating_to_speed_milli": {"expr": "330"}}}"#,
        )],
    );
    let err = match load_pack_stack(&[base_dir, mod_a, mod_b, mod_c]) {
        Ok(_) => panic!("mod-c must conflict with mod-a's move.rating_to_speed_milli"),
        Err(err) => err,
    };
    assert!(
        err.contains("formula:move.rating_to_speed_milli"),
        "expected per-slot conflict on move.rating_to_speed_milli, got: {err}"
    );
}

#[test]
fn mod_banner_while_paused_in_play_call_unpauses_cleanly_without_rng_clobber() {
    let loaded = load_pack_stack(&[sandbox_pack_dir()]).expect("mount sandbox");
    let away = loaded.league.teams[0].clone();
    let home = loaded.league.teams[1].clone();
    let mut m_plain = MatchState::new(
        &loaded.league,
        away.clone(),
        home.clone(),
        ControlMode::PlayerAway,
        77,
    );
    let mut m_banner = MatchState::new(&loaded.league, away, home, ControlMode::PlayerAway, 77);

    // Advance both twin matches identically until PlayCall.
    let mut a1 = Vec::new();
    let mut a2 = Vec::new();
    for f in 0..500u32 {
        let pad = if f % 25 == 0 { Pad::A } else { Pad::RIGHT };
        m_plain.step(pad, &mut a1);
        m_banner.step(pad, &mut a2);
        if matches!(m_plain.phase, MatchPhase::PlayCall { .. }) {
            break;
        }
    }
    assert!(
        matches!(m_plain.phase, MatchPhase::PlayCall { .. }),
        "expected match to reach PlayCall"
    );
    assert_eq!(m_plain.phase, m_banner.phase);

    // Release buttons, then press START to pause in PlayCall.
    m_plain.step(Pad::EMPTY, &mut a1);
    m_banner.step(Pad::EMPTY, &mut a2);
    m_plain.step(Pad::START, &mut a1);
    m_banner.step(Pad::START, &mut a2);
    assert!(m_plain.paused && m_banner.paused);

    // Trigger a mod banner while paused in PlayCall!
    assert!(m_banner.show_mod_banner("MOD EVENT", "DRIVE BOOST", 10));
    assert!(
        matches!(m_banner.phase, MatchPhase::PlayCall { .. }),
        "mod banner must NOT overwrite MatchPhase::PlayCall"
    );
    assert_eq!(
        m_banner.mod_banner(),
        Some(("MOD EVENT", "DRIVE BOOST", 10))
    );

    // While paused, banner timer stays frozen and rendering succeeds.
    m_plain.step(Pad::EMPTY, &mut a1);
    m_banner.step(Pad::EMPTY, &mut a2);
    assert_eq!(
        m_banner.mod_banner(),
        Some(("MOD EVENT", "DRIVE BOOST", 10))
    );
    let mut fb = FrameBuffer::new();
    m_banner.render(&mut fb, &loaded.league.chr_banks);

    // Pressing START unpauses cleanly (no freeze!).
    m_plain.step(Pad::START, &mut a1);
    m_banner.step(Pad::START, &mut a2);
    assert!(!m_plain.paused && !m_banner.paused);

    // Advance 15 frames and confirm banner expires AND phase/play-call state/RNG stay identical!
    for _ in 0..15 {
        m_plain.step(Pad::EMPTY, &mut a1);
        m_banner.step(Pad::EMPTY, &mut a2);
    }
    assert_eq!(m_banner.mod_banner(), None);
    assert_eq!(
        m_plain.phase, m_banner.phase,
        "non-intrusive mod banner must not clobber PlayCall selection or RNG"
    );
}

#[test]
fn runtime_formula_fault_and_unknown_dynamic_cpu_action_surface_diagnostics() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    let fault_mod = tmp.path().join("fault-mod");
    write_overlay(
        &fault_mod,
        r#"{"schema_version":1,"id":"fault-mod","name":"Fault Mod","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "patches/rules/faults.json",
            r#"{
                "formulas": {
                    "move.rating_to_speed_milli": { "expr": "1000 / (rating - 50)" }
                },
                "rule_tables": {
                    "cpu.offense_play": [
                        { "id": "dyn_bad", "priority": 100, "when": "down == 1", "value": "if yards_to_go > 5 { \"unknown_play\" } else { \"pass\" }" }
                    ]
                }
            }"#,
        )],
    );

    let loaded = load_pack_stack(&[base_dir, fault_mod]).expect("valid syntax mounts");
    let mut runtime = AudibleModRuntime::from_content(&loaded.content, loaded.pack_grants.clone())
        .expect("order graph");
    let rules = PackMatchRules::new(Arc::new(loaded.rules)).with_shared_runtime(
        runtime.shared_cpu_playcall(),
        runtime.shared_rule_diagnostics(),
    );

    // Division by zero at rating == 50 must fall back safely to vanilla AND record a diagnostic.
    let speed = rules.rating_to_speed(50);
    assert!((speed - (0.095 + 0.50 * 0.085)).abs() < 1e-6);

    // Unknown dynamic CPU action string must fall back to Default AND record a diagnostic.
    assert_eq!(
        rules.cpu_offense_choice(1, 10, 50, 40),
        CpuPlayChoice::Default
    );

    let diags = rules.runtime_diagnostics();
    assert!(
        diags
            .iter()
            .any(|d| d.contains("move.rating_to_speed_milli")),
        "expected runtime fault diagnostic for move.rating_to_speed_milli: {diags:?}"
    );
    assert!(
        diags.iter().any(|d| d.contains("unknown_play")),
        "expected unknown action diagnostic for unknown_play: {diags:?}"
    );

    // Diagnostics also surface through AudibleModRuntime::drain_warnings().
    let warnings = runtime.drain_warnings();
    assert_eq!(warnings.len(), 2);
}

#[test]
fn bonus_points_and_subsequent_scoring_saturate_u16_without_overflow() {
    #[derive(Debug)]
    struct AlwaysKickFgRules;
    impl MatchRules for AlwaysKickFgRules {
        fn field_goal_max_range(&self, _kicking_ability: u8) -> f32 {
            100.0
        }
        fn cpu_offense_choice(
            &self,
            _down: u8,
            _yards_to_go: i32,
            _dist_to_goal: i32,
            _pass_bias: u8,
        ) -> CpuPlayChoice {
            CpuPlayChoice::FieldGoal
        }
    }

    let loaded = load_pack_stack(&[sandbox_pack_dir()]).expect("mount sandbox");
    let away = loaded.league.teams[0].clone();
    let home = loaded.league.teams[1].clone();
    let mut m = MatchState::with_rules(
        &loaded.league,
        away,
        home,
        ControlMode::CpuVsCpu,
        99,
        Arc::new(AlwaysKickFgRules),
    );

    m.award_bonus_points(TeamSide::Away, u16::MAX - 2);
    m.award_bonus_points(TeamSide::Away, 10);
    m.award_bonus_points(TeamSide::Home, u16::MAX - 2);
    m.award_bonus_points(TeamSide::Home, 10);
    assert_eq!(m.scores(), (u16::MAX, u16::MAX));
    assert_eq!(m.away_stats.quarter_points[0], u16::MAX);
    assert_eq!(m.home_stats.quarter_points[0], u16::MAX);

    // Step simulation until an actual native scoring event (field goal / TD / safety)
    // fires while both scores are already at u16::MAX, proving zero panic or wrap!
    let mut audio = Vec::new();
    let mut native_score_events = 0usize;
    for _ in 0..1_200 {
        m.step(Pad::EMPTY, &mut audio);
        for ev in m.drain_match_events() {
            if let MatchEvent::Score {
                away_score,
                home_score,
                ..
            } = ev
            {
                native_score_events += 1;
                assert_eq!(away_score, u16::MAX);
                assert_eq!(home_score, u16::MAX);
            }
        }
        if native_score_events > 0 {
            break;
        }
    }
    assert!(
        native_score_events > 0,
        "expected at least one native MatchEvent::Score while scores were saturated at u16::MAX"
    );
    assert_eq!(m.scores(), (u16::MAX, u16::MAX));
    assert_eq!(m.away_stats.quarter_points[0], u16::MAX);
    assert_eq!(m.home_stats.quarter_points[0], u16::MAX);
}

#[test]
fn five_phase_hook_contracts_enforce_register_observe_and_before_veto() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);
    let mod_a = tmp.path().join("mod-a");
    write_overlay(
        &mod_a,
        &format!(
            r#"{{"schema_version":1,"id":"mod-a","name":"A","version":"1.0.0","kind":"overlay","capabilities":["{CAP_MOD_STATE_WRITE}"]}}"#
        ),
        &[],
    );
    let loaded = load_pack_stack(&[base_dir, mod_a]).expect("mount");
    let mut runtime =
        AudibleModRuntime::from_content(&loaded.content, loaded.pack_grants).expect("order graph");

    let log: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let hook = HookId::new(HOOK_PLAY_START).unwrap();
    let mut hb = HookRegistry::builder();

    let l_reg = Arc::clone(&log);
    hb.register(
        hook.clone(),
        HookMeta {
            layer: 1,
            pack: PackId::new("mod-a").unwrap(),
            handler_id: "reg".to_owned(),
            phase: HookPhase::Register,
            priority: 0,
        },
        AudibleHookHandler(Arc::new(move |_, ctx| {
            l_reg.lock().unwrap().push("register");
            ctx.emit(AudibleCommand::SetFlag {
                key: "mod-a:booted".to_owned(),
                value: true,
            })
            .expect("register may emit state init");
        })),
    );
    let l_obs = Arc::clone(&log);
    hb.register(
        hook.clone(),
        HookMeta {
            layer: 1,
            pack: PackId::new("mod-a").unwrap(),
            handler_id: "obs".to_owned(),
            phase: HookPhase::Observe,
            priority: 0,
        },
        AudibleHookHandler(Arc::new(move |_, ctx| {
            l_obs.lock().unwrap().push("observe");
            assert_eq!(ctx.veto(), Err(HookEmitError::VetoOnlyInBeforePhase));
        })),
    );
    let l_bef = Arc::clone(&log);
    hb.register(
        hook.clone(),
        HookMeta {
            layer: 1,
            pack: PackId::new("mod-a").unwrap(),
            handler_id: "bef".to_owned(),
            phase: HookPhase::Before,
            priority: 0,
        },
        AudibleHookHandler(Arc::new(move |_, ctx| {
            l_bef.lock().unwrap().push("before:veto");
            ctx.veto().expect("before phase may veto");
        })),
    );
    let l_rep = Arc::clone(&log);
    hb.register(
        hook.clone(),
        HookMeta {
            layer: 1,
            pack: PackId::new("mod-a").unwrap(),
            handler_id: "rep".to_owned(),
            phase: HookPhase::Replace,
            priority: 0,
        },
        AudibleHookHandler(Arc::new(move |_, _| {
            l_rep.lock().unwrap().push("replace:should_not_run");
        })),
    );
    let l_aft = Arc::clone(&log);
    hb.register(
        hook,
        HookMeta {
            layer: 1,
            pack: PackId::new("mod-a").unwrap(),
            handler_id: "aft".to_owned(),
            phase: HookPhase::After,
            priority: 0,
        },
        AudibleHookHandler(Arc::new(move |_, _| {
            l_aft.lock().unwrap().push("after:should_not_run");
        })),
    );

    let registry = runtime.build_hooks(hb).expect("build hooks");
    runtime.set_hooks(registry);
    runtime.dispatch_register();
    assert!(
        runtime
            .mod_state()
            .flag(&StateKey::parse("mod-a:booted").unwrap())
    );
    assert_eq!(*log.lock().unwrap(), vec!["register"]);

    // Drive match until PlayStart fires; Before vetoes Replace and After!
    let mut session = GameSession::new(loaded.league, StartupCondition::ValidExisting);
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
        assert!(guard < 500);
    }
    session.step(Pad::A);
    session.step(Pad::EMPTY);
    session.step(Pad::A);
    session.step(Pad::EMPTY);
    session.step(Pad::START);
    for f in 0..500u32 {
        let pad = if f % 20 == 0 { Pad::A } else { Pad::RIGHT };
        session.step(pad);
        runtime.on_tick(&mut session);
        if log.lock().unwrap().len() > 1 {
            break;
        }
    }
    assert_eq!(
        *log.lock().unwrap(),
        vec!["register", "observe", "before:veto"]
    );
}

#[test]
fn production_host_auto_wires_declarative_hooks_scripts_providers_and_isolated_mod_state_persistence()
 {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    let saves_root = tmp.path().join("saves");
    make_base_copy(&base_dir);

    let prod_mod = tmp.path().join("prod-mod");
    write_overlay(
        &prod_mod,
        &format!(
            r#"{{"schema_version":1,"id":"prod-mod","name":"Prod Mod","version":"1.0.0","kind":"overlay","capabilities":["{CAP_MOD_STATE_WRITE}","{CAP_MATCH_SCORE}","{CAP_AUDIO_CUE}","{CAP_MATCH_BANNER}"]}}"#
        ),
        &[(
            "patches/rules/prod.json",
            r#"{
                "formulas": {
                    "move.rating_to_speed_milli": { "expr": "215" }
                },
                "hooks": {
                    "boot_flag": {
                        "hook": "match.on_play_start",
                        "phase": "register",
                        "command": "set_flag",
                        "key": "prod-mod:registered",
                        "flag": true
                    },
                    "mark_play_start": {
                        "hook": "match.on_play_start",
                        "phase": "after",
                        "command": "set_var",
                        "key": "prod-mod:play_seen",
                        "value": 7
                    }
                },
                "scripts": {
                    "snap_reward": {
                        "steps": [
                            { "op": "wait_signal", "signal": "match.on_snap" },
                            { "op": "award_bonus_points", "side": "away", "points": 3 },
                            { "op": "play_sfx", "sfx": "crowd_cheer" },
                            { "op": "emit_banner", "title": "SNAP BONUS", "detail": "+3 PTS", "ticks": 30 }
                        ]
                    }
                }
            }"#,
        )],
    );

    let loaded = load_pack_stack(&[base_dir.clone(), prod_mod.clone()]).expect("mount prod stack");
    assert_eq!(
        loaded.save_plan.scope,
        SaveScope::Profile {
            slug: "prod-mod".to_owned()
        }
    );

    let settings_path = tmp.path().join("settings.json");
    let store = Store::<AudibleSettings>::open(&settings_path, &MigrationContext::default());
    let mut host = GameHostState::from_loaded_with_saves_root(
        loaded,
        saves_root.clone(),
        StartupCondition::ValidExisting,
        store,
        None,
    )
    .expect("build host state");

    // 1. Register hook already executed automatically inside from_loaded_with_saves_root!
    let key_reg = StateKey::parse("prod-mod:registered").unwrap();
    let key_play = StateKey::parse("prod-mod:play_seen").unwrap();
    assert!(
        host.mod_runtime().mod_state().flag(&key_reg),
        "declarative Register hook must execute automatically in production host"
    );

    // 2. Installing a provider AFTER GameHostState construction updates GameSession's live rules!
    let mut pb = ProviderRegistry::builder();
    pb.register(
        ProviderSlotId::new(SLOT_CPU_PLAYCALL).unwrap(),
        ProviderSource {
            layer: 1,
            pack: PackId::new("prod-mod").unwrap(),
            provider_id: "live_ai".to_owned(),
        },
        CpuPlaycallProvider(Arc::new(|_, _, _, _| {
            CpuPlaycallOutcome::Choose(CpuPlayChoice::FieldGoal)
        })),
    );
    let providers = host
        .mod_runtime()
        .build_providers(pb)
        .expect("build providers");
    host.mod_runtime_mut().set_providers(providers);
    assert_eq!(
        host.session().rules().cpu_offense_choice(1, 10, 60, 50),
        CpuPlayChoice::FieldGoal,
        "GameSession's live MatchRules must immediately reflect providers installed on AudibleModRuntime"
    );

    // 3. Step GameHostState into a live match and through a snap without ANY manual wiring!
    advance_host_to_live_match(&mut host);
    let mut rewarded = false;
    for f in 0..600u32 {
        let pad = if f % 20 == 0 { Pad::A } else { Pad::RIGHT };
        host.step_and_tick(pad);
        if host.session().match_scores().is_some_and(|(a, _)| a >= 3) {
            rewarded = true;
            break;
        }
    }
    assert!(
        rewarded,
        "declarative snap_reward script must wake on snap and award +3 bonus points"
    );
    assert_eq!(
        host.mod_runtime().mod_state().var(&key_play),
        7,
        "declarative after hook must update prod-mod:play_seen"
    );
    assert_eq!(
        host.session().mod_banner().map(|(t, d, _)| (t, d)),
        Some(("SNAP BONUS", "+3 PTS"))
    );
    assert!(
        host.drain_audio_events()
            .contains(&AudioEvent::PlaySfx(SfxCue::CrowdCheer))
    );

    // 4. Flush settings -> persists ModStateFile atomically under isolated saves/mods/prod-mod/!
    host.flush_settings();
    let expected_isolated = saves_root.join("mods/prod-mod/audible.mod_state.json");
    assert!(
        expected_isolated.is_file(),
        "expected mod state persisted at {}",
        expected_isolated.display()
    );
    assert!(
        !saves_root.join("audible.mod_state.json").exists(),
        "modded profile must NOT pollute vanilla saves root"
    );

    // 5. Restarting from the same saves_root reloads persisted flags & counters automatically!
    let loaded2 = load_pack_stack(&[base_dir, prod_mod]).expect("remount prod stack");
    let store2 = Store::<AudibleSettings>::open(&settings_path, &MigrationContext::default());
    let host2 = GameHostState::from_loaded_with_saves_root(
        loaded2,
        saves_root,
        StartupCondition::ValidExisting,
        store2,
        None,
    )
    .expect("rebuild host state");
    assert!(host2.mod_runtime().mod_state().flag(&key_reg));
    assert_eq!(host2.mod_runtime().mod_state().var(&key_play), 7);
}
