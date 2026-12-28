//! Targeted Round 1 regression tests for Phase 3 (`kit-wasm`) + Phase 4
//! (`kit-ui` + `kit-bevy-shell::presentation` + unified `mods` CLI).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use audible_audio::{AudioRouter, ResolvedSfx};
use audible_client::audio::{compute_cue_sink_volume, resolve_sfx_with_cues};
use audible_client::game_host::{GameHostState, install_game_client};
use audible_client::league_load::load_pack_stack;
use audible_client::mod_runtime::{CAP_MOD_STATE_WRITE, CAP_WASM_AI};
use audible_client::mods_cli::{inspect_mods, validate_mods};
use audible_client::presentation::{
    BUILTIN_POST_BROADCAST_WGSL, SHADER_SLOT_POST_BROADCAST, trusted_overlay_theme,
};
use audible_core::{CpuPlayChoice, SfxCue, StartupCondition};
use audible_schema::{AudibleSettings, AudioSettings, AudioSource};
use bevy::input::InputPlugin;
use bevy::prelude::{App, Assets, BackgroundColor, ClearColor, Color, Font, Image, MinimalPlugins};
use kit_bevy_shell::presentation::rgba8_to_color;
use kit_settings::{MigrationContext, Store};
use kit_ui::{Rgba8, ShaderError};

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

fn make_root_copy(dst: &Path, id: &str, kind: &str, name: &str) {
    copy_dir_recursive(&sandbox_pack_dir(), dst);
    let manifest_path = dst.join("mod.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).expect("read mod.json"))
            .expect("parse mod.json");
    manifest["id"] = serde_json::json!(id);
    manifest["kind"] = serde_json::json!(kind);
    manifest["name"] = serde_json::json!(name);
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("serialize mod.json"),
    )
    .expect("write root mod.json");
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
    push_leb_u32(out, u32::try_from(payload.len()).expect("len"));
    out.extend_from_slice(payload);
}

fn push_str(out: &mut Vec<u8>, s: &str) {
    push_leb_u32(out, u32::try_from(s.len()).expect("len"));
    out.extend_from_slice(s.as_bytes());
}

fn push_body(out: &mut Vec<u8>, body: &[u8]) {
    push_leb_u32(out, u32::try_from(body.len()).expect("len"));
    out.extend_from_slice(body);
}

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
    push_body(
        &mut code,
        &[0x00, 0x03, 0x40, 0x0C, 0x00, 0x0B, 0x41, 0x00, 0x0B],
    );
    push_section(&mut wasm, 10, &code);
    wasm
}

fn wasm_constant_play(code_byte: u8) -> Vec<u8> {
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
    push_body(&mut code, &[0x00, 0x41, code_byte, 0x0B]);
    push_section(&mut wasm, 10, &code);
    wasm
}

/// Builds a `.wasm` module exporting `choose_play(i32,i32,i32,i32)->i32` that
/// embeds `key` at offset 0 in exported linear memory `"memory"` and calls
/// `audible.read_var(0, key.len())`, returning its low 32 bits as the play code.
fn wasm_read_var_as_play_code(key: &str) -> Vec<u8> {
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];

    // Type 0: (i32, i32) -> i64
    // Type 1: (i32, i32, i32, i32) -> i32
    let mut ty = vec![0x02];
    ty.extend_from_slice(&[0x60, 0x02, 0x7F, 0x7F, 0x01, 0x7E]);
    ty.extend_from_slice(&[0x60, 0x04, 0x7F, 0x7F, 0x7F, 0x7F, 0x01, 0x7F]);
    push_section(&mut wasm, 1, &ty);

    // Import func 0: audible.read_var : type 0
    let mut imp = vec![0x01];
    push_str(&mut imp, "audible");
    push_str(&mut imp, "read_var");
    imp.extend_from_slice(&[0x00, 0x00]);
    push_section(&mut wasm, 2, &imp);

    // Function: func 1 uses type 1
    push_section(&mut wasm, 3, &[0x01, 0x01]);

    // Memory: 1 page min, 1 page max
    push_section(&mut wasm, 5, &[0x01, 0x01, 0x01, 0x01]);

    // Exports: "memory" (mem 0) and "choose_play" (func 1)
    let mut exp = vec![0x02];
    push_str(&mut exp, "memory");
    exp.extend_from_slice(&[0x02, 0x00]);
    push_str(&mut exp, "choose_play");
    exp.extend_from_slice(&[0x00, 0x01]);
    push_section(&mut wasm, 7, &exp);

    // Code: i32.const 0; i32.const len; call 0; i32.wrap_i64; end
    let mut body = vec![0x00, 0x41, 0x00, 0x41];
    push_leb_u32(&mut body, u32::try_from(key.len()).expect("key len"));
    body.extend_from_slice(&[0x10, 0x00, 0xA7, 0x0B]);
    let mut code = vec![0x01];
    push_body(&mut code, &body);
    push_section(&mut wasm, 10, &code);

    // Data segment: active mem 0, offset i32.const 0 end, key bytes
    let mut data = vec![0x01, 0x00, 0x41, 0x00, 0x0B];
    push_str(&mut data, key);
    push_section(&mut wasm, 11, &data);

    wasm
}

/// Builds a `.wasm` module exporting a MEMORY (not a function!) named `choose_play`.
fn wasm_memory_exported_as_choose_play() -> Vec<u8> {
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
    push_section(&mut wasm, 5, &[0x01, 0x01, 0x01, 0x01]);
    let mut exp = vec![0x01];
    push_str(&mut exp, "choose_play");
    exp.extend_from_slice(&[0x02, 0x00]);
    push_section(&mut wasm, 7, &exp);
    wasm
}

/// Builds a `.wasm` module exporting `choose_play(i32) -> i32` (wrong parameter count).
fn wasm_wrong_signature_choose_play() -> Vec<u8> {
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
    push_section(&mut wasm, 1, &[0x01, 0x60, 0x01, 0x7F, 0x01, 0x7F]);
    push_section(&mut wasm, 3, &[0x01, 0x00]);
    let mut exp = vec![0x01];
    push_str(&mut exp, "choose_play");
    exp.extend_from_slice(&[0x00, 0x00]);
    push_section(&mut wasm, 7, &exp);
    let mut code = vec![0x01];
    push_body(&mut code, &[0x00, 0x20, 0x00, 0x0B]);
    push_section(&mut wasm, 10, &code);
    wasm
}

fn minimal_valid_wav_bytes() -> Vec<u8> {
    let sample_rate: u32 = 8000;
    let num_samples: u32 = 80;
    let data_bytes = num_samples * 2;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..num_samples {
        let sample: i16 = if i % 4 < 2 { 12000 } else { -12000 };
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

#[test]
fn mods_validate_and_inspect_run_full_audible_mount_and_runtime_staging() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_root_copy(&base_dir, "base", "base", "Synthetic Base");

    // Unauthorized WASM provider (lacks `wasm_ai`): kit-pack schema passes, but
    // Audible's runtime staging rejects it! `mods validate` and `mods inspect`
    // MUST catch this so they never approve a stack that `play` rejects.
    let unauth_wasm = tmp.path().join("unauth-wasm");
    let wasm = wasm_constant_play(2);
    write_overlay_bytes(
        &unauth_wasm,
        r#"{"schema_version":1,"id":"unauth-wasm","name":"Unauth","version":"1.0.0","kind":"overlay"}"#,
        &[
            ("assets/wasm/ai.wasm", &wasm),
            (
                "patches/rules/ai.json",
                br#"{"wasm_providers":{"match.cpu_playcall":{"module":"wasm/ai.wasm"}}}"#,
            ),
        ],
    );

    let settings = tmp.path().join("settings.json");
    let stack = vec![base_dir, unauth_wasm];

    let val = validate_mods(&stack, &settings).expect("validate report");
    assert!(
        !val.ok,
        "mods validate must fail on unauthorized WASM provider"
    );
    assert!(
        val.errors.iter().any(|e| e.contains(CAP_WASM_AI)),
        "expected wasm_ai error in validate_mods, got: {:?}",
        val.errors
    );

    let insp = inspect_mods(&stack, &settings).expect("inspect report");
    assert!(
        insp.mount_errors.iter().any(|e| e.contains(CAP_WASM_AI)),
        "expected wasm_ai error in inspect_mods mount_errors, got: {:?}",
        insp.mount_errors
    );
}

#[test]
fn mods_cli_preserves_explicit_reorder_errors_and_standalone_total_conversion() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_root_copy(&base_dir, "base", "base", "Synthetic Base");

    // 1. Out-of-order explicit overlays: mod-b declares load_after: ["mod-a"],
    //    but caller passes [base, mod-b, mod-a] -> NeedsReorder!
    let mod_a = tmp.path().join("mod-a");
    write_overlay_bytes(
        &mod_a,
        r#"{"schema_version":1,"id":"mod-a","name":"A","version":"1.0.0","kind":"overlay"}"#,
        &[],
    );
    let mod_b = tmp.path().join("mod-b");
    write_overlay_bytes(
        &mod_b,
        r#"{"schema_version":1,"id":"mod-b","name":"B","version":"1.0.0","kind":"overlay","load_after":["mod-a"]}"#,
        &[],
    );

    let settings = tmp.path().join("settings.json");
    let wrong_order = vec![base_dir, mod_b, mod_a];

    let val = validate_mods(&wrong_order, &settings).expect("validate report");
    assert!(
        !val.ok,
        "explicit out-of-order stack must fail mods validate"
    );
    let insp = inspect_mods(&wrong_order, &settings).expect("inspect report");
    assert!(
        !insp.ready,
        "explicit out-of-order stack must not be ready in mods inspect"
    );

    // 2. Explicit standalone TotalConversion succeeds cleanly as root!
    let tc_dir = tmp.path().join("tc-league");
    make_root_copy(
        &tc_dir,
        "tc-league",
        "total_conversion",
        "Standalone TC League",
    );
    let tc_stack = vec![tc_dir];

    let tc_val = validate_mods(&tc_stack, &settings).expect("validate TC");
    assert!(
        tc_val.ok,
        "standalone TC must pass validate_mods: {:?}",
        tc_val.errors
    );
    assert_eq!(tc_val.load_order, vec!["tc-league"]);

    let tc_insp = inspect_mods(&tc_stack, &settings).expect("inspect TC");
    assert!(tc_insp.ready);
    assert!(tc_insp.mount_errors.is_empty());
    assert_eq!(tc_insp.load_order, vec!["tc-league"]);
    assert_eq!(tc_insp.save_scope.as_deref(), Some("tc-league"));
}

#[test]
fn trapped_wasm_provider_falls_back_to_vanilla_without_executing_rule_table() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_root_copy(&base_dir, "base", "base", "Synthetic Base");

    // Overlay A supplies an always-Pass `cpu.offense_play` rule table.
    let rule_mod = tmp.path().join("rule-pass");
    write_overlay_bytes(
        &rule_mod,
        r#"{"schema_version":1,"id":"rule-pass","name":"Rule Pass","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "patches/rules/cpu.json",
            br#"{
                "rule_tables": {
                    "cpu.offense_play": [
                        { "id": "always_pass", "priority": 100, "when": "true", "value": "\"pass\"" }
                    ]
                }
            }"#,
        )],
    );

    // Overlay B supplies an infinite-loop WASM CPU provider.
    let wasm = wasm_infinite_loop();
    let wasm_mod = tmp.path().join("loop-wasm");
    write_overlay_bytes(
        &wasm_mod,
        &format!(
            r#"{{"schema_version":1,"id":"loop-wasm","name":"Loop","version":"1.0.0","kind":"overlay","capabilities":["{CAP_WASM_AI}"]}}"#
        ),
        &[
            ("assets/wasm/loop.wasm", &wasm),
            (
                "patches/rules/wasm.json",
                br#"{"wasm_providers":{"match.cpu_playcall":{"module":"wasm/loop.wasm","max_fuel":400}}}"#,
            ),
        ],
    );

    let loaded = load_pack_stack(&[base_dir, rule_mod, wasm_mod]).expect("mount stack");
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

    // First call hits fuel limit -> MUST return vanilla Default, NOT rule-pass's Pass!
    assert_eq!(
        host.session().rules().cpu_offense_choice(1, 10, 50, 50),
        CpuPlayChoice::Default
    );
    // Subsequent call on poisoned provider MUST also stay on vanilla Default, NOT Pass!
    assert_eq!(
        host.session().rules().cpu_offense_choice(2, 10, 50, 50),
        CpuPlayChoice::Default
    );
    let warnings = host.mod_runtime_mut().drain_warnings();
    assert!(
        warnings.iter().any(|w| w.contains("loop-wasm")),
        "expected loop-wasm trap warning: {warnings:?}"
    );
}

#[test]
fn base_root_declaring_executable_wasm_provider_is_rejected() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_root_copy(&base_dir, "base", "base", "Synthetic Base");

    fs::create_dir_all(base_dir.join("wasm")).expect("mkdir wasm");
    fs::write(base_dir.join("wasm/ai.wasm"), wasm_constant_play(2)).expect("write base wasm");
    fs::create_dir_all(base_dir.join("rules")).expect("mkdir rules");
    fs::write(
        base_dir.join("rules/ai.json"),
        r#"{"wasm_providers":{"match.cpu_playcall":{"module":"wasm/ai.wasm"}}}"#,
    )
    .expect("write base rules");

    let err = match load_pack_stack(&[base_dir]) {
        Ok(_) => panic!("Base root declaring executable WASM provider must be rejected"),
        Err(err) => err,
    };
    assert!(
        err.contains("cannot be declared in `base` root pack"),
        "expected base-root WASM rejection, got: {err}"
    );
}

#[test]
fn wasm_read_var_enforces_own_pack_namespace_isolation() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_root_copy(&base_dir, "base", "base", "Synthetic Base");

    // 1. Reading own pack's key (`wasm-own:choice` initialized to 4 = FieldGoal by Register hook) succeeds!
    let own_wasm = wasm_read_var_as_play_code("wasm-own:choice");
    let own_mod = tmp.path().join("wasm-own");
    write_overlay_bytes(
        &own_mod,
        &format!(
            r#"{{"schema_version":1,"id":"wasm-own","name":"Own","version":"1.0.0","kind":"overlay","capabilities":["{CAP_WASM_AI}","{CAP_MOD_STATE_WRITE}"]}}"#
        ),
        &[
            ("assets/wasm/own.wasm", &own_wasm),
            (
                "patches/rules/own.json",
                br#"{
                    "hooks": {
                        "init_var": {
                            "hook": "match.on_play_start",
                            "phase": "register",
                            "command": "set_var",
                            "key": "wasm-own:choice",
                            "value": 4
                        }
                    },
                    "wasm_providers": {
                        "match.cpu_playcall": { "module": "wasm/own.wasm" }
                    }
                }"#,
            ),
        ],
    );
    let loaded_own = load_pack_stack(&[base_dir.clone(), own_mod]).expect("mount own");
    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let mut host_own = GameHostState::from_loaded_with_saves_root(
        loaded_own,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store,
        None,
    )
    .expect("build host own");
    assert_eq!(
        host_own.session().rules().cpu_offense_choice(1, 10, 50, 50),
        CpuPlayChoice::FieldGoal
    );
    assert!(host_own.mod_runtime_mut().drain_warnings().is_empty());

    // 2. Reading a foreign pack's key (`other-pack:secret`) is DENIED, traps, poisons, and falls back!
    let foreign_wasm = wasm_read_var_as_play_code("other-pack:secret");
    let foreign_mod = tmp.path().join("wasm-foreign");
    write_overlay_bytes(
        &foreign_mod,
        &format!(
            r#"{{"schema_version":1,"id":"wasm-foreign","name":"Foreign","version":"1.0.0","kind":"overlay","capabilities":["{CAP_WASM_AI}"]}}"#
        ),
        &[
            ("assets/wasm/foreign.wasm", &foreign_wasm),
            (
                "patches/rules/foreign.json",
                br#"{"wasm_providers":{"match.cpu_playcall":{"module":"wasm/foreign.wasm"}}}"#,
            ),
        ],
    );
    let loaded_foreign = load_pack_stack(&[base_dir, foreign_mod]).expect("mount foreign");
    let store2 = Store::<AudibleSettings>::open(
        &tmp.path().join("settings2.json"),
        &MigrationContext::default(),
    );
    let mut host_foreign = GameHostState::from_loaded_with_saves_root(
        loaded_foreign,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store2,
        None,
    )
    .expect("build host foreign");
    assert_eq!(
        host_foreign
            .session()
            .rules()
            .cpu_offense_choice(1, 10, 50, 50),
        CpuPlayChoice::Default
    );
    let warnings = host_foreign.mod_runtime_mut().drain_warnings();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("cannot read foreign state key")),
        "expected foreign namespace read denial, got: {warnings:?}"
    );
}

#[test]
fn wasm_export_abi_rejects_non_function_export_and_wrong_signature_at_staging() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_root_copy(&base_dir, "base", "base", "Synthetic Base");

    // 1. Memory exported as `choose_play` must fail at staging time.
    let mem_mod = tmp.path().join("wasm-mem-exp");
    let mem_wasm = wasm_memory_exported_as_choose_play();
    write_overlay_bytes(
        &mem_mod,
        &format!(
            r#"{{"schema_version":1,"id":"wasm-mem-exp","name":"Mem","version":"1.0.0","kind":"overlay","capabilities":["{CAP_WASM_AI}"]}}"#
        ),
        &[
            ("assets/wasm/mem.wasm", &mem_wasm),
            (
                "patches/rules/ai.json",
                br#"{"wasm_providers":{"match.cpu_playcall":{"module":"wasm/mem.wasm"}}}"#,
            ),
        ],
    );
    let loaded_mem = load_pack_stack(&[base_dir.clone(), mem_mod]).expect("schema mounts");
    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let err_mem = match GameHostState::from_loaded_with_saves_root(
        loaded_mem,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store,
        None,
    ) {
        Ok(_) => panic!("memory export named choose_play must be rejected at staging"),
        Err(err) => err,
    };
    assert!(
        err_mem.contains("must be a function"),
        "expected non-function export error, got: {err_mem}"
    );

    // 2. Wrong function signature `(i32) -> i32` must fail at staging time.
    let sig_mod = tmp.path().join("wasm-bad-sig");
    let sig_wasm = wasm_wrong_signature_choose_play();
    write_overlay_bytes(
        &sig_mod,
        &format!(
            r#"{{"schema_version":1,"id":"wasm-bad-sig","name":"Sig","version":"1.0.0","kind":"overlay","capabilities":["{CAP_WASM_AI}"]}}"#
        ),
        &[
            ("assets/wasm/sig.wasm", &sig_wasm),
            (
                "patches/rules/ai.json",
                br#"{"wasm_providers":{"match.cpu_playcall":{"module":"wasm/sig.wasm"}}}"#,
            ),
        ],
    );
    let loaded_sig = load_pack_stack(&[base_dir, sig_mod]).expect("schema mounts");
    let store2 = Store::<AudibleSettings>::open(
        &tmp.path().join("settings2.json"),
        &MigrationContext::default(),
    );
    let err_sig = match GameHostState::from_loaded_with_saves_root(
        loaded_sig,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store2,
        None,
    ) {
        Ok(_) => panic!("wrong WASM signature must be rejected at staging"),
        Err(err) => err,
    };
    assert!(
        err_sig.contains("incompatible signature"),
        "expected signature mismatch error, got: {err_sig}"
    );
}

#[test]
fn shader_utf8_oversized_and_naga_compile_failures_report_accurate_diagnostics() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_root_copy(&base_dir, "base", "base", "Synthetic Base");

    // 1. Invalid UTF-8 bytes report `invalid UTF-8` (NOT NUL byte!) and fall back to built-in.
    let utf8_mod = tmp.path().join("shader-utf8");
    write_overlay_bytes(
        &utf8_mod,
        r#"{"schema_version":1,"id":"shader-utf8","name":"Bad UTF-8","version":"1.0.0","kind":"overlay"}"#,
        &[("assets/shaders/post.broadcast.wgsl", &[0xFF, 0xFE, 0x80])],
    );
    let loaded_utf8 = load_pack_stack(&[base_dir.clone(), utf8_mod]).expect("mount utf8");
    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let mut host_utf8 = GameHostState::from_loaded_with_saves_root(
        loaded_utf8,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store,
        None,
    )
    .expect("build host utf8");
    assert_eq!(
        host_utf8
            .shader_overrides()
            .resolve(SHADER_SLOT_POST_BROADCAST)
            .unwrap()
            .wgsl,
        BUILTIN_POST_BROADCAST_WGSL
    );
    let warnings_utf8 = host_utf8.mod_runtime_mut().drain_warnings();
    assert!(
        warnings_utf8.iter().any(|w| w.contains("invalid UTF-8")),
        "expected explicit invalid UTF-8 warning, got: {warnings_utf8:?}"
    );
    assert!(
        !warnings_utf8.iter().any(|w| w.contains("NUL")),
        "must not misreport UTF-8 failure as NUL byte: {warnings_utf8:?}"
    );

    // 2. Statically balanced WGSL with real WGSL syntax error triggers `naga` + `mark_compile_failed`!
    let naga_mod = tmp.path().join("shader-naga-err");
    write_overlay_bytes(
        &naga_mod,
        r#"{"schema_version":1,"id":"shader-naga-err","name":"Naga Err","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "assets/shaders/post.broadcast.wgsl",
            b"@fragment fn fs_main() -> @location(0) vec4<f32> { return ???; }",
        )],
    );
    let loaded_naga = load_pack_stack(&[base_dir.clone(), naga_mod]).expect("mount naga");
    let store2 = Store::<AudibleSettings>::open(
        &tmp.path().join("settings2.json"),
        &MigrationContext::default(),
    );
    let host_naga = GameHostState::from_loaded_with_saves_root(
        loaded_naga,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store2,
        None,
    )
    .expect("build host naga");
    let resolved = host_naga
        .shader_overrides()
        .resolve(SHADER_SLOT_POST_BROADCAST)
        .unwrap();
    assert_eq!(resolved.wgsl, BUILTIN_POST_BROADCAST_WGSL);
    assert!(resolved.used_fallback);
    assert!(
        host_naga
            .shader_overrides()
            .diagnostics()
            .iter()
            .any(|d| matches!(d.errors.as_slice(), [ShaderError::CompileFailed { .. }])),
        "expected ShaderError::CompileFailed from naga parser, got: {:?}",
        host_naga.shader_overrides().diagnostics()
    );

    // 3. Oversized shader (> 64 KiB) is rejected by bounded reader before full read.
    let big_mod = tmp.path().join("shader-big");
    let big_bytes = vec![b' '; 70 * 1024];
    write_overlay_bytes(
        &big_mod,
        r#"{"schema_version":1,"id":"shader-big","name":"Big","version":"1.0.0","kind":"overlay"}"#,
        &[("assets/shaders/post.broadcast.wgsl", &big_bytes)],
    );
    let loaded_big = load_pack_stack(&[base_dir, big_mod]).expect("mount big");
    let store3 = Store::<AudibleSettings>::open(
        &tmp.path().join("settings3.json"),
        &MigrationContext::default(),
    );
    let mut host_big = GameHostState::from_loaded_with_saves_root(
        loaded_big,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store3,
        None,
    )
    .expect("build host big");
    let warnings_big = host_big.mod_runtime_mut().drain_warnings();
    assert!(
        warnings_big
            .iter()
            .any(|w| w.contains("exceeds maximum of")),
        "expected bounded size rejection warning, got: {warnings_big:?}"
    );
}

#[test]
fn live_moddable_viewport_theme_and_live_audio_cue_routing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_root_copy(&base_dir, "base", "base", "Synthetic Base");

    let wav_bytes = minimal_valid_wav_bytes();
    let pres_mod = tmp.path().join("pres-live");
    write_overlay_bytes(
        &pres_mod,
        r#"{"schema_version":1,"id":"pres-live","name":"Pres Live","version":"1.0.0","kind":"overlay"}"#,
        &[
            (
                "patches/themes/viewport.json",
                br##"{"colors":{"viewport.bg":"#102030ff","panel.bg":"#00ff00ff"}}"##,
            ),
            (
                "patches/audio_cues/whistle.json",
                br#"{
                    "cues": {
                        "sfx.whistle": {
                            "bus": "sfx",
                            "asset_stem": "audio/sfx/custom_whistle",
                            "volume_pct": 150
                        }
                    }
                }"#,
            ),
            ("assets/audio/sfx/custom_whistle.wav", &wav_bytes),
        ],
    );

    let loaded = load_pack_stack(&[base_dir, pres_mod]).expect("mount pres-live");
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
    .expect("build host");

    // 1. AuthenticRp2a03 bypasses external PCM audio cues so hardware NES audio stays untouched.
    let authentic_settings = AudioSettings {
        source: AudioSource::AuthenticRp2a03,
        ..AudioSettings::default()
    };
    let (auth_sfx, _, auth_warnings) = resolve_sfx_with_cues(
        host.content(),
        host.audio_cues(),
        SfxCue::Whistle,
        &authentic_settings,
    );
    assert!(auth_warnings.is_empty());
    assert!(matches!(
        auth_sfx,
        ResolvedSfx::BuiltinRp2a03(SfxCue::Whistle)
    ));

    // 2. ModOverride routes `sfx.whistle` through AudioCueTable to decoded external WAV with 1.5x gain!
    let mod_settings = AudioSettings {
        source: AudioSource::ModOverride,
        ..AudioSettings::default()
    };
    let (resolved_sfx, meta, warnings) = resolve_sfx_with_cues(
        host.content(),
        host.audio_cues(),
        SfxCue::Whistle,
        &mod_settings,
    );
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    assert!(matches!(resolved_sfx, ResolvedSfx::External { .. }));
    assert!((meta.volume_scale - 1.5).abs() < 1e-6);
    let gains = AudioRouter::gains(&mod_settings, false);
    assert!(
        (compute_cue_sink_volume(gains, meta.bus, 0.0)).abs() < 1e-6,
        "muted cue (volume_pct: 0) must stay silent after gain recalculation"
    );

    // 2. Live Bevy host consumes `viewport.bg` from UiTrustZone::Moddable for ClearColor
    //    while keeping shell overlay backdrop strictly on UiTrustZone::TrustedOverlay!
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, InputPlugin))
        .init_resource::<Assets<Image>>()
        .init_resource::<Assets<Font>>();
    install_game_client(&mut app, host);
    app.update();

    let clear = app.world().resource::<ClearColor>();
    assert_eq!(clear.0, rgba8_to_color(Rgba8::new(16, 32, 48, 255)));

    let expected_trusted = rgba8_to_color(trusted_overlay_theme().color("panel.bg").unwrap());
    let mut bg_q = app.world_mut().query::<&BackgroundColor>();
    let overlay_bgs: Vec<Color> = bg_q.iter(app.world()).map(|b| b.0).collect();
    assert!(overlay_bgs.contains(&expected_trusted));
}

#[test]
fn cli_json_error_output_and_audio_cue_conflict_directory_attribution() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_root_copy(&base_dir, "base", "base", "Synthetic Base");

    // 1. Unordered cross-file audio_cues conflict attributes to `audio_cues` (NOT `themes`!).
    let cue_a = tmp.path().join("cue-a");
    write_overlay_bytes(
        &cue_a,
        r#"{"schema_version":1,"id":"cue-a","name":"Cue A","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "patches/audio_cues/a.json",
            br#"{"cues":{"sfx.whistle":{"bus":"sfx","asset_stem":"audio/sfx/a"}}}"#,
        )],
    );
    let cue_b = tmp.path().join("cue-b");
    write_overlay_bytes(
        &cue_b,
        r#"{"schema_version":1,"id":"cue-b","name":"Cue B","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "patches/audio_cues/b.json",
            br#"{"cues":{"sfx.whistle":{"bus":"sfx","asset_stem":"audio/sfx/b"}}}"#,
        )],
    );
    let conflict_err = match load_pack_stack(&[base_dir, cue_a, cue_b]) {
        Ok(_) => panic!("unordered cross-file audio_cue conflict must fail"),
        Err(err) => err,
    };
    assert!(
        conflict_err.contains("audio_cues"),
        "expected audio_cues directory attribution, got: {conflict_err}"
    );
    assert!(
        !conflict_err.contains("themes:"),
        "audio_cue conflict must not be misattributed to themes: {conflict_err}"
    );

    // 2. CLI `--json` error output emits valid JSON on stdout AND exits non-zero!
    let bin = env!("CARGO_BIN_EXE_audible-client");
    let sandbox = sandbox_pack_dir();
    let sandbox_dup = sandbox.join(".");

    let val_out = Command::new(bin)
        .args(["mods", "validate", "--json"])
        .arg(&sandbox)
        .arg(&sandbox_dup)
        .output()
        .expect("run audible-client mods validate --json");
    assert!(!val_out.status.success(), "duplicate pack path must exit 1");
    let val_json: serde_json::Value = serde_json::from_slice(&val_out.stdout)
        .expect("mods validate --json must emit valid JSON even on load errors");
    assert_eq!(val_json["ok"], serde_json::json!(false));

    let insp_out = Command::new(bin)
        .args(["mods", "inspect", "--json"])
        .arg(&sandbox)
        .arg(&sandbox_dup)
        .output()
        .expect("run audible-client mods inspect --json");
    assert!(
        !insp_out.status.success(),
        "duplicate pack path must exit 1"
    );
    let insp_json: serde_json::Value = serde_json::from_slice(&insp_out.stdout)
        .expect("mods inspect --json must emit valid JSON even on load errors");
    assert_eq!(insp_json["ready"], serde_json::json!(false));
}
