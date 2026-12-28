//! End-to-end integration tests for Phase 3 (`kit-wasm` replaceable sandboxed
//! subsystem providers) and Phase 4 (`kit-ui` + `kit-bevy-shell::presentation`
//! themes with `UiTrustZone` isolation, validated `.wgsl` shader overrides,
//! logical audio cue routing, and unified `mods` CLI operations).

use std::fs;
use std::path::{Path, PathBuf};

use audible_client::game_host::{GameHostState, install_game_client};
use audible_client::league_load::load_pack_stack;
use audible_client::mod_runtime::CAP_WASM_AI;
use audible_client::mods_cli::{inspect_mods, scaffold_mod, validate_mods};
use audible_client::presentation::{
    BUILTIN_POST_BROADCAST_WGSL, SHADER_SLOT_POST_BROADCAST, trusted_overlay_theme,
};
use audible_core::{CpuPlayChoice, StartupCondition};
use audible_schema::AudibleSettings;
use bevy::input::InputPlugin;
use bevy::prelude::{App, Assets, BackgroundColor, Color, Font, Image, MinimalPlugins};
use kit_bevy_shell::presentation::{ShaderOverrides, ThemePalette, rgba8_to_color};
use kit_pack::manifest::PackKind;
use kit_pack::saves::SaveScope;
use kit_settings::{MigrationContext, Store};
use kit_ui::{AudioBus, Rgba8, UiTrustZone};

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

fn write_overlay_bytes(dir: &Path, manifest_json: &str, files: &[(&str, &[u8])]) {
    fs::create_dir_all(dir).expect("create overlay dir");
    fs::write(dir.join("mod.json"), manifest_json).expect("write overlay mod.json");
    for (rel, body) in files {
        let target = dir.join(rel);
        fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
        fs::write(&target, body).expect("write overlay file");
    }
}

// --- Minimal WebAssembly 1.0 binary encoder helpers (zero external deps) ---

fn push_leb_u32(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let mut byte = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn push_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
    out.push(id);
    push_leb_u32(out, u32::try_from(payload.len()).expect("section len"));
    out.extend_from_slice(payload);
}

fn push_str(out: &mut Vec<u8>, s: &str) {
    push_leb_u32(out, u32::try_from(s.len()).expect("str len"));
    out.extend_from_slice(s.as_bytes());
}

fn push_body(out: &mut Vec<u8>, body: &[u8]) {
    push_leb_u32(out, u32::try_from(body.len()).expect("body len"));
    out.extend_from_slice(body);
}

/// Builds a valid `.wasm` module exporting `choose_play(i32,i32,i32,i32)->i32`
/// that imports `audible.read_situation_field(i32)->i32` and
/// `audible.log_decision(i32)->i32`, returning FieldGoal (4) on 4th down and
/// Pass (2) otherwise while invoking both host imports.
fn wasm_choose_play_with_host_abi() -> Vec<u8> {
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];

    // Section 1 (Type):
    // type 0: (i32) -> i32
    // type 1: (i32, i32, i32, i32) -> i32
    let mut ty = vec![0x02];
    ty.extend_from_slice(&[0x60, 0x01, 0x7F, 0x01, 0x7F]);
    ty.extend_from_slice(&[0x60, 0x04, 0x7F, 0x7F, 0x7F, 0x7F, 0x01, 0x7F]);
    push_section(&mut wasm, 1, &ty);

    // Section 2 (Import):
    // func 0: audible.read_situation_field : type 0
    // func 1: audible.log_decision : type 0
    let mut imp = vec![0x02];
    push_str(&mut imp, "audible");
    push_str(&mut imp, "read_situation_field");
    imp.extend_from_slice(&[0x00, 0x00]);
    push_str(&mut imp, "audible");
    push_str(&mut imp, "log_decision");
    imp.extend_from_slice(&[0x00, 0x00]);
    push_section(&mut wasm, 2, &imp);

    // Section 3 (Function): 1 defined function (func 2) using type 1.
    push_section(&mut wasm, 3, &[0x01, 0x01]);

    // Section 7 (Export): "choose_play" -> func 2.
    let mut exp = vec![0x01];
    push_str(&mut exp, "choose_play");
    exp.extend_from_slice(&[0x00, 0x02]);
    push_section(&mut wasm, 7, &exp);

    // Section 10 (Code): 1 body
    //   i32.const 0; call 0 (read_situation_field(0) == down)
    //   i32.const 4; i32.eq
    //   if (result i32) i32.const 4 else i32.const 2 end
    //   local.tee 0
    //   call 1 (log_decision)
    //   drop
    //   local.get 0
    //   end
    let mut code = vec![0x01];
    let body = [
        0x00, // 0 local decls
        0x41, 0x00, // i32.const 0
        0x10, 0x00, // call 0 (audible.read_situation_field)
        0x41, 0x04, // i32.const 4
        0x46, // i32.eq
        0x04, 0x7F, // if (result i32)
        0x41, 0x04, // i32.const 4 (FieldGoal)
        0x05, // else
        0x41, 0x02, // i32.const 2 (Pass)
        0x0B, // end if
        0x22, 0x00, // local.tee 0
        0x10, 0x01, // call 1 (audible.log_decision)
        0x1A, // drop
        0x20, 0x00, // local.get 0
        0x0B, // end func
    ];
    push_body(&mut code, &body);
    push_section(&mut wasm, 10, &code);
    wasm
}

/// Builds a minimal `.wasm` module exporting `choose_play(i32,i32,i32,i32)->i32`
/// that returns a constant `play_code`.
fn wasm_constant_play(play_code: u8) -> Vec<u8> {
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
    push_section(
        &mut wasm,
        1,
        &[0x01, 0x60, 0x04, 0x7F, 0x7F, 0x7F, 0x7F, 0x01, 0x7F],
    );
    push_section(&mut wasm, 3, &[0x01, 0x00]);
    let mut exp = vec![0x01];
    push_str(&mut exp, "choose_play");
    exp.extend_from_slice(&[0x00, 0x00]);
    push_section(&mut wasm, 7, &exp);
    let mut code = vec![0x01];
    push_body(&mut code, &[0x00, 0x41, play_code, 0x0B]);
    push_section(&mut wasm, 10, &code);
    wasm
}

/// Builds a minimal `.wasm` module exporting `choose_play(i32,i32,i32,i32)->i32`
/// that loops forever until `kit-wasm` fuel exhaustion traps and poisons it.
fn wasm_infinite_loop() -> Vec<u8> {
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
    push_section(
        &mut wasm,
        1,
        &[0x01, 0x60, 0x04, 0x7F, 0x7F, 0x7F, 0x7F, 0x01, 0x7F],
    );
    push_section(&mut wasm, 3, &[0x01, 0x00]);
    let mut exp = vec![0x01];
    push_str(&mut exp, "choose_play");
    exp.extend_from_slice(&[0x00, 0x00]);
    push_section(&mut wasm, 7, &exp);
    let mut code = vec![0x01];
    // loop br 0 end i32.const 0 end
    push_body(
        &mut code,
        &[0x00, 0x03, 0x40, 0x0C, 0x00, 0x0B, 0x41, 0x00, 0x0B],
    );
    push_section(&mut wasm, 10, &code);
    wasm
}

#[test]
fn wasm_ai_provider_replaces_cpu_playcall_with_host_abi_in_live_host() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    let wasm_bytes = wasm_choose_play_with_host_abi();
    let ai_mod = tmp.path().join("wasm-ai");
    write_overlay_bytes(
        &ai_mod,
        &format!(
            r#"{{"schema_version":1,"id":"wasm-ai","name":"WASM AI","version":"1.0.0","kind":"overlay","capabilities":["{CAP_WASM_AI}"]}}"#
        ),
        &[
            ("assets/wasm/cpu_playcall.wasm", &wasm_bytes),
            (
                "patches/rules/ai.json",
                br#"{
                    "wasm_providers": {
                        "match.cpu_playcall": {
                            "module": "wasm/cpu_playcall.wasm",
                            "export": "choose_play",
                            "max_fuel": 10000
                        }
                    }
                }"#,
            ),
        ],
    );

    let loaded = load_pack_stack(&[base_dir, ai_mod]).expect("mount WASM AI stack");
    assert_eq!(
        loaded.save_plan.scope,
        SaveScope::Profile {
            slug: "wasm-ai".to_owned()
        },
        "WASM gameplay provider must isolate saves"
    );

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
    .expect("host installs WASM provider");

    assert_eq!(
        host.session().rules().cpu_offense_choice(1, 10, 50, 50),
        CpuPlayChoice::Pass,
        "1st down must invoke WASM provider and return Pass"
    );
    assert_eq!(
        host.session().rules().cpu_offense_choice(4, 10, 50, 50),
        CpuPlayChoice::FieldGoal,
        "4th down must read situation via audible.read_situation_field and return FieldGoal"
    );
    assert!(
        host.mod_runtime_mut().drain_warnings().is_empty(),
        "valid WASM AI calls must produce zero warnings"
    );
}

#[test]
fn wasm_infinite_loop_hits_fuel_poisons_records_warning_and_falls_back_to_vanilla() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    let loop_bytes = wasm_infinite_loop();
    let bad_mod = tmp.path().join("loop-ai");
    write_overlay_bytes(
        &bad_mod,
        &format!(
            r#"{{"schema_version":1,"id":"loop-ai","name":"Loop AI","version":"1.0.0","kind":"overlay","capabilities":["{CAP_WASM_AI}"]}}"#
        ),
        &[
            ("assets/wasm/loop.wasm", &loop_bytes),
            (
                "patches/rules/ai.json",
                br#"{
                    "wasm_providers": {
                        "match.cpu_playcall": {
                            "module": "wasm/loop.wasm",
                            "export": "choose_play",
                            "max_fuel": 500
                        }
                    }
                }"#,
            ),
        ],
    );

    let loaded = load_pack_stack(&[base_dir, bad_mod]).expect("mount loop WASM stack");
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
    .expect("host instantiates WASM module");

    // First call hits fuel limit, poisons cleanly, and falls back to vanilla Default.
    assert_eq!(
        host.session().rules().cpu_offense_choice(1, 10, 50, 50),
        CpuPlayChoice::Default
    );
    let warnings = host.mod_runtime_mut().drain_warnings();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("loop-ai") && w.contains("poisoned")),
        "expected poisoned fuel exhaustion warning, got: {warnings:?}"
    );

    // Subsequent call stays poisoned, falls back immediately, and does not hang or spam warnings.
    assert_eq!(
        host.session().rules().cpu_offense_choice(2, 8, 40, 50),
        CpuPlayChoice::Default
    );
    assert!(host.mod_runtime_mut().drain_warnings().is_empty());
}

#[test]
fn wasm_provider_enforces_capability_semantic_conflict_and_owner_asset_binding() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    let pass_wasm = wasm_constant_play(2);
    let run_wasm = wasm_constant_play(1);

    // 1. Unauthorized pack (missing `wasm_ai` capability) cannot register a WASM provider.
    let unauth_mod = tmp.path().join("unauth-wasm");
    write_overlay_bytes(
        &unauth_mod,
        r#"{"schema_version":1,"id":"unauth-wasm","name":"Unauth","version":"1.0.0","kind":"overlay"}"#,
        &[
            ("assets/wasm/ai.wasm", &pass_wasm),
            (
                "patches/rules/ai.json",
                br#"{"wasm_providers":{"match.cpu_playcall":{"module":"wasm/ai.wasm"}}}"#,
            ),
        ],
    );
    let loaded_unauth = load_pack_stack(&[base_dir.clone(), unauth_mod]).expect("schema mounts");
    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let err = match GameHostState::from_loaded_with_saves_root(
        loaded_unauth,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store,
        None,
    ) {
        Ok(_) => panic!("unauthorized WASM provider must be rejected"),
        Err(err) => err,
    };
    assert!(
        err.contains(CAP_WASM_AI),
        "expected capability error: {err}"
    );

    // 2. Unordered conflict between two overlays claiming `match.cpu_playcall`.
    let mod_a = tmp.path().join("wasm-a");
    write_overlay_bytes(
        &mod_a,
        &format!(
            r#"{{"schema_version":1,"id":"wasm-a","name":"A","version":"1.0.0","kind":"overlay","capabilities":["{CAP_WASM_AI}"]}}"#
        ),
        &[
            ("assets/wasm/a.wasm", &pass_wasm),
            (
                "patches/rules/a.json",
                br#"{"wasm_providers":{"match.cpu_playcall":{"module":"wasm/a.wasm"}}}"#,
            ),
        ],
    );
    let mod_b_unordered = tmp.path().join("wasm-b-unordered");
    write_overlay_bytes(
        &mod_b_unordered,
        &format!(
            r#"{{"schema_version":1,"id":"wasm-b","name":"B","version":"1.0.0","kind":"overlay","capabilities":["{CAP_WASM_AI}"]}}"#
        ),
        &[
            ("assets/wasm/b.wasm", &run_wasm),
            (
                "patches/rules/b.json",
                br#"{"wasm_providers":{"match.cpu_playcall":{"module":"wasm/b.wasm"}}}"#,
            ),
        ],
    );
    let conflict_err = match load_pack_stack(&[base_dir.clone(), mod_a.clone(), mod_b_unordered]) {
        Ok(_) => panic!("unordered WASM provider conflict must be rejected"),
        Err(err) => err,
    };
    assert!(
        conflict_err.contains("wasm_provider:match.cpu_playcall"),
        "expected semantic conflict on wasm_provider:match.cpu_playcall, got: {conflict_err}"
    );

    // 3. Cross-pack `.wasm` asset hijack (mod-hijack loads after wasm-a without `wasm_ai`
    //    and overwrites `assets/wasm/a.wasm` without replacing wasm-a's declaration).
    let mod_hijack = tmp.path().join("wasm-hijack");
    write_overlay_bytes(
        &mod_hijack,
        r#"{"schema_version":1,"id":"wasm-hijack","name":"Hijack","version":"1.0.0","kind":"overlay","load_after":["wasm-a"]}"#,
        &[("assets/wasm/a.wasm", &run_wasm)],
    );
    let hijack_err = match load_pack_stack(&[base_dir.clone(), mod_a.clone(), mod_hijack]) {
        Ok(_) => panic!("cross-pack .wasm payload hijack must be rejected"),
        Err(err) => err,
    };
    assert!(
        hijack_err.contains("cannot execute `.wasm` asset"),
        "expected owner-asset binding error, got: {hijack_err}"
    );

    // 4. Ordered override with `load_after: ["wasm-a"]` cleanly wins and executes Run (1).
    let mod_b_ordered = tmp.path().join("wasm-b-ordered");
    write_overlay_bytes(
        &mod_b_ordered,
        &format!(
            r#"{{"schema_version":1,"id":"wasm-b","name":"B","version":"1.0.0","kind":"overlay","load_after":["wasm-a"],"capabilities":["{CAP_WASM_AI}"]}}"#
        ),
        &[
            ("assets/wasm/b.wasm", &run_wasm),
            (
                "patches/rules/b.json",
                br#"{"wasm_providers":{"match.cpu_playcall":{"module":"wasm/b.wasm"}}}"#,
            ),
        ],
    );
    let loaded_ordered =
        load_pack_stack(&[base_dir, mod_a, mod_b_ordered]).expect("ordered WASM override mounts");
    let store2 = Store::<AudibleSettings>::open(
        &tmp.path().join("settings2.json"),
        &MigrationContext::default(),
    );
    let host = GameHostState::from_loaded_with_saves_root(
        loaded_ordered,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store2,
        None,
    )
    .expect("host mounts ordered WASM override");
    assert_eq!(
        host.session().rules().cpu_offense_choice(1, 10, 50, 50),
        CpuPlayChoice::Run
    );
}

#[test]
fn presentation_theme_keeps_vanilla_saves_and_isolates_trusted_overlay() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    let theme_mod = tmp.path().join("neon-theme");
    write_overlay_bytes(
        &theme_mod,
        r#"{"schema_version":1,"id":"neon-theme","name":"Neon Theme","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "patches/themes/neon.json",
            br##"{
                "colors": {
                    "hud.bg": "#ff0080ff",
                    "panel.bg": "#00ff00ff"
                },
                "spacing": {
                    "hud.padding": 12
                },
                "fonts": {
                    "hud": "fonts/retro_hud"
                }
            }"##,
        )],
    );

    let loaded = load_pack_stack(&[base_dir.clone(), theme_mod]).expect("mount theme overlay");
    assert_eq!(
        loaded.save_plan.scope,
        SaveScope::Vanilla,
        "theme-only overlay must keep SaveScope::Vanilla"
    );

    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let host = GameHostState::from_loaded_with_saves_root(
        loaded,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store,
        None,
    )
    .expect("build host with theme");

    // Moddable zone reflects mod theme tokens.
    let expected_mod_bg = rgba8_to_color(Rgba8::new(255, 0, 128, 255));
    assert_eq!(
        host.theme_palette()
            .color(UiTrustZone::Moddable, "hud.bg", Color::BLACK),
        expected_mod_bg
    );
    assert_eq!(
        host.theme_palette()
            .spacing(UiTrustZone::Moddable, "hud.padding", 0.0),
        12.0
    );
    assert_eq!(
        host.theme_palette().moddable_font_stem("hud"),
        Some("fonts/retro_hud")
    );

    // TrustedOverlay remains strictly immutable even though the mod set `panel.bg`!
    let expected_trusted_bg = rgba8_to_color(
        trusted_overlay_theme()
            .color("panel.bg")
            .expect("built-in panel.bg"),
    );
    assert_eq!(
        host.theme_palette()
            .color(UiTrustZone::TrustedOverlay, "panel.bg", Color::BLACK),
        expected_trusted_bg
    );

    // Verify Bevy host mounts ThemePalette + ShaderOverrides resources and builds
    // the protected shell overlay using TrustedOverlay styling.
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, InputPlugin))
        .init_resource::<Assets<Image>>()
        .init_resource::<Assets<Font>>();
    install_game_client(&mut app, host);
    app.update();

    assert!(app.world().contains_resource::<ThemePalette>());
    assert!(app.world().contains_resource::<ShaderOverrides>());
    let mut bg_q = app.world_mut().query::<&BackgroundColor>();
    let overlay_bgs: Vec<Color> = bg_q.iter(app.world()).map(|b| b.0).collect();
    assert!(
        overlay_bgs.contains(&expected_trusted_bg),
        "protected shell overlay must use TrustedOverlay color, got: {overlay_bgs:?}"
    );

    // Invalid hex color fails closed at mount time.
    let bad_theme = tmp.path().join("bad-theme");
    write_overlay_bytes(
        &bad_theme,
        r#"{"schema_version":1,"id":"bad-theme","name":"Bad Theme","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "patches/themes/bad.json",
            br##"{"colors":{"hud.bg":"#ZZZZZZ"}}"##,
        )],
    );
    let bad_err = match load_pack_stack(&[base_dir, bad_theme]) {
        Ok(_) => panic!("invalid hex color must fail closed at mount"),
        Err(err) => err,
    };
    assert!(
        bad_err.contains("invalid hex color"),
        "expected invalid hex color diagnostic, got: {bad_err}"
    );
}

#[test]
fn shader_overrides_validate_wgsl_keep_vanilla_saves_and_fall_back_fail_closed() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    // 1. Valid fragment WGSL override activates and keeps SaveScope::Vanilla.
    let valid_wgsl = "@fragment fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(0.2, 0.4, 0.8, 1.0); }";
    let good_shader = tmp.path().join("good-shader");
    write_overlay_bytes(
        &good_shader,
        r#"{"schema_version":1,"id":"good-shader","name":"Good Shader","version":"1.0.0","kind":"overlay"}"#,
        &[("assets/shaders/post.broadcast.wgsl", valid_wgsl.as_bytes())],
    );
    let loaded_good = load_pack_stack(&[base_dir.clone(), good_shader]).expect("mount good shader");
    assert_eq!(loaded_good.save_plan.scope, SaveScope::Vanilla);
    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let host_good = GameHostState::from_loaded_with_saves_root(
        loaded_good,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store,
        None,
    )
    .expect("build host with valid shader");
    let resolved = host_good
        .shader_overrides()
        .resolve(SHADER_SLOT_POST_BROADCAST)
        .expect("post.broadcast registered");
    assert_eq!(resolved.wgsl, valid_wgsl);
    assert_eq!(resolved.owner.map(|p| p.as_str()), Some("good-shader"));
    assert!(!resolved.used_fallback);
    assert!(host_good.shader_overrides().diagnostics().is_empty());

    // 2. Forbidden `@compute` / `var<storage>` shader falls back fail-closed to built-in WGSL
    //    and records both a ShaderDiagnostic and a runtime warning.
    let bad_wgsl = "@compute @workgroup_size(1) fn cs() {} @fragment fn fs_main() {}";
    let bad_shader = tmp.path().join("bad-shader");
    write_overlay_bytes(
        &bad_shader,
        r#"{"schema_version":1,"id":"bad-shader","name":"Bad Shader","version":"1.0.0","kind":"overlay"}"#,
        &[("assets/shaders/post.broadcast.wgsl", bad_wgsl.as_bytes())],
    );
    let loaded_bad = load_pack_stack(&[base_dir, bad_shader]).expect("mount bad shader");
    assert_eq!(loaded_bad.save_plan.scope, SaveScope::Vanilla);
    let store2 = Store::<AudibleSettings>::open(
        &tmp.path().join("settings2.json"),
        &MigrationContext::default(),
    );
    let mut host_bad = GameHostState::from_loaded_with_saves_root(
        loaded_bad,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store2,
        None,
    )
    .expect("build host with fallback shader");
    let fallback = host_bad
        .shader_overrides()
        .resolve(SHADER_SLOT_POST_BROADCAST)
        .expect("post.broadcast registered");
    assert_eq!(fallback.wgsl, BUILTIN_POST_BROADCAST_WGSL);
    assert!(fallback.owner.is_none());
    assert!(fallback.used_fallback);
    assert_eq!(host_bad.shader_overrides().diagnostics().len(), 1);
    assert_eq!(
        host_bad.shader_overrides().diagnostics()[0].owner.as_str(),
        "bad-shader"
    );
    let warnings = host_bad.mod_runtime_mut().drain_warnings();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("post.broadcast") && w.contains("bad-shader")),
        "expected shader fallback warning, got: {warnings:?}"
    );
}

#[test]
fn audio_cues_resolve_layer_first_with_fallback_stem_and_keep_vanilla_saves() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    let cue_mod_a = tmp.path().join("cue-a");
    write_overlay_bytes(
        &cue_mod_a,
        r#"{"schema_version":1,"id":"cue-a","name":"Cue A","version":"1.0.0","kind":"overlay"}"#,
        &[
            (
                "patches/audio_cues/sfx.json",
                br#"{
                    "cues": {
                        "sfx.big_play": {
                            "bus": "sfx",
                            "asset_stem": "audio/sfx/big_play",
                            "volume_pct": 120,
                            "pitch_cents": 50,
                            "fallback_stem": "audio/sfx/fallback_cheer"
                        }
                    }
                }"#,
            ),
            ("assets/audio/sfx/fallback_cheer.wav", b"RIFF....WAVE"),
        ],
    );

    let loaded_a = load_pack_stack(&[base_dir.clone(), cue_mod_a.clone()]).expect("mount cue-a");
    assert_eq!(
        loaded_a.save_plan.scope,
        SaveScope::Vanilla,
        "audio_cues + audio assets must keep SaveScope::Vanilla"
    );
    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let host_a = GameHostState::from_loaded_with_saves_root(
        loaded_a,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store,
        None,
    )
    .expect("build host A");
    let fb_cue = host_a
        .resolve_audio_cue("sfx.big_play")
        .expect("fallback stem resolves");
    assert_eq!(fb_cue.bus, AudioBus::Sfx);
    assert_eq!(fb_cue.asset_path.as_str(), "audio/sfx/fallback_cheer.wav");
    assert_eq!(fb_cue.pack.as_str(), "cue-a");
    assert_eq!(fb_cue.volume_pct, 120);
    assert_eq!(fb_cue.pitch_cents, 50);
    assert!(fb_cue.used_fallback);

    // Higher overlay supplies primary `.wav` (even while cue-a also has `.ogg` on lower layer,
    // higher layer `.wav` wins via layer-first precedence!).
    let cue_mod_b = tmp.path().join("cue-b");
    write_overlay_bytes(
        &cue_mod_b,
        r#"{"schema_version":1,"id":"cue-b","name":"Cue B","version":"1.0.0","kind":"overlay"}"#,
        &[("assets/audio/sfx/big_play.wav", b"RIFF....WAVE")],
    );
    let loaded_b = load_pack_stack(&[base_dir, cue_mod_a, cue_mod_b]).expect("mount cue-a+cue-b");
    assert_eq!(loaded_b.save_plan.scope, SaveScope::Vanilla);
    let store2 = Store::<AudibleSettings>::open(
        &tmp.path().join("settings2.json"),
        &MigrationContext::default(),
    );
    let host_b = GameHostState::from_loaded_with_saves_root(
        loaded_b,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store2,
        None,
    )
    .expect("build host B");
    let primary_cue = host_b
        .resolve_audio_cue("sfx.big_play")
        .expect("primary stem resolves");
    assert_eq!(primary_cue.asset_path.as_str(), "audio/sfx/big_play.wav");
    assert_eq!(primary_cue.pack.as_str(), "cue-b");
    assert!(!primary_cue.used_fallback);
}

#[test]
fn unified_mods_cli_inspect_validate_and_scaffold_end_to_end() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_base_copy(&base_dir);

    let starter_dir = tmp.path().join("my-starter-mod");
    let written = scaffold_mod(
        &starter_dir,
        "my-starter-mod",
        "My Starter Mod",
        PackKind::Overlay,
        Some("base"),
    )
    .expect("scaffold starter overlay");
    assert_eq!(written, vec!["mod.json".to_owned()]);

    let settings_path = tmp.path().join("settings.json");
    let stack = vec![base_dir.clone(), starter_dir.clone()];

    let inspect = inspect_mods(&stack, &settings_path).expect("inspect scaffolded stack");
    assert!(inspect.ready, "expected ready plan: {:?}", inspect);
    assert!(inspect.mount_errors.is_empty());
    assert_eq!(inspect.load_order, vec!["base", "my-starter-mod"]);
    assert_eq!(inspect.save_scope.as_deref(), Some("vanilla"));
    assert!(inspect.stack_fingerprint.is_some());
    let human = inspect.format_human();
    assert!(human.contains("Status: ready"));
    assert!(human.contains("base -> my-starter-mod"));
    let json_text = serde_json::to_string_pretty(&inspect).expect("serialize inspect JSON");
    assert!(json_text.contains("my-starter-mod"));

    let validate = validate_mods(&stack, &settings_path).expect("validate scaffolded stack");
    assert!(validate.ok, "expected ok validation: {:?}", validate);
    assert!(validate.errors.is_empty());

    // Inject an invalid theme color into the scaffolded overlay and confirm validate_mods fails closed!
    let bad_theme_path = starter_dir.join("patches/themes/broken.json");
    fs::create_dir_all(bad_theme_path.parent().unwrap()).expect("mkdir themes");
    fs::write(&bad_theme_path, r##"{"colors":{"hud.bg":"#12345"}}"##).expect("write bad theme");
    let invalid = validate_mods(&stack, &settings_path).expect("validate returns report");
    assert!(!invalid.ok);
    assert!(
        invalid
            .errors
            .iter()
            .any(|e| e.contains("invalid hex color")),
        "expected invalid hex color error in validate report, got: {:?}",
        invalid.errors
    );
}
