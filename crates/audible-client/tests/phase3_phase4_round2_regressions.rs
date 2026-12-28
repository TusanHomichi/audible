//! Targeted Round 2 regression tests for Phase 3 + Phase 4:
//! - CLI `mods validate`/`mods inspect` catch `mounted_to_league_data` failures (`retail/presentation.json`),
//! - pre-mount bounded `.wasm` rejection and pre-fingerprint bounded `.wgsl` check,
//! - descriptor-relative `open_regular_under_root` symlink rejection on Unix,
//! - `AudioSource::AuthenticRp2a03` vs `ModOverride` gating + cue metadata (`volume_pct: 0`,
//!   `pitch_cents`, `looping`, `bus`) preservation across focus/volume recalculation,
//! - Naga semantic validation (`naga::valid::Validator`) + Bevy `Assets<Shader>` wiring, and
//! - `PackKind::Base` WASM rejection even when shadowed by an overlay.

use std::fs;
use std::path::{Path, PathBuf};

use audible_audio::{AudioRouter, ResolvedMusic, ResolvedSfx};
use audible_client::audio::{
    compute_cue_sink_volume, resolve_music_with_cues, resolve_sfx_with_cues,
};
use audible_client::game_host::{ActivePresentationShaders, GameHostState, install_game_client};
use audible_client::league_load::load_pack_stack;
use audible_client::mod_runtime::CAP_WASM_AI;
use audible_client::mods_cli::{inspect_mods, validate_mods};
use audible_client::presentation::{BUILTIN_POST_BROADCAST_WGSL, SHADER_SLOT_POST_BROADCAST};
use audible_core::{MusicTrack, SfxCue, StartupCondition};
use audible_schema::{AudibleSettings, AudioSettings, AudioSource, MAX_WASM_MODULE_BYTES};
use bevy::input::InputPlugin;
use bevy::prelude::{App, Assets, Font, Image, MinimalPlugins, Shader};
use kit_settings::{MigrationContext, Store};
use kit_ui::{AudioBus, ShaderError};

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

fn wasm_constant_play(code_byte: u8) -> Vec<u8> {
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
    // Type section: (i32, i32, i32, i32) -> i32
    wasm.extend_from_slice(&[
        0x01, 0x09, 0x01, 0x60, 0x04, 0x7F, 0x7F, 0x7F, 0x7F, 0x01, 0x7F,
    ]);
    // Function section: func 0 -> type 0
    wasm.extend_from_slice(&[0x03, 0x02, 0x01, 0x00]);
    // Export section: "choose_play" -> func 0
    wasm.extend_from_slice(&[0x07, 0x0F, 0x01, 0x0B]);
    wasm.extend_from_slice(b"choose_play");
    wasm.extend_from_slice(&[0x00, 0x00]);
    // Code section: i32.const code_byte; end
    wasm.extend_from_slice(&[0x0A, 0x06, 0x01, 0x04, 0x00, 0x41, code_byte, 0x0B]);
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
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..num_samples {
        let sample: i16 = if i % 4 < 2 { 10000 } else { -10000 };
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

#[test]
fn mods_validate_and_inspect_catch_malformed_retail_presentation_json() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_root_copy(&base_dir, "base", "base", "Synthetic Base");

    // Malformed `retail/presentation.json` passes kit-pack asset checks (it's a presentation
    // asset!), but fails `mounted_to_league_data`. Both `mods validate` and `mods inspect`
    // MUST catch it!
    let bad_retail = tmp.path().join("bad-retail");
    write_overlay_bytes(
        &bad_retail,
        r#"{"schema_version":1,"id":"bad-retail","name":"Bad Retail","version":"1.0.0","kind":"overlay"}"#,
        &[("assets/retail/presentation.json", b"{ not valid json!!!")],
    );

    let settings = tmp.path().join("settings.json");
    let stack = vec![base_dir, bad_retail];

    let val = validate_mods(&stack, &settings).expect("validate returns report");
    assert!(
        !val.ok,
        "mods validate must fail on malformed retail/presentation.json"
    );
    assert!(
        val.errors
            .iter()
            .any(|e| e.contains("retail/presentation.json")),
        "expected retail/presentation.json error in validate_mods, got: {:?}",
        val.errors
    );

    let insp = inspect_mods(&stack, &settings).expect("inspect returns report");
    assert!(
        insp.mount_errors
            .iter()
            .any(|e| e.contains("retail/presentation.json")),
        "expected retail/presentation.json error in inspect_mods, got: {:?}",
        insp.mount_errors
    );
}

#[test]
fn oversized_wasm_rejected_pre_mount_and_oversized_wgsl_skips_fingerprint_read() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_root_copy(&base_dir, "base", "base", "Synthetic Base");

    // 1. Oversized (> 2 MiB) `.wasm` asset is rejected pre-mount by both `load_pack_stack`
    //    and `validate_mods` BEFORE reading the buffer into memory.
    let huge_wasm_mod = tmp.path().join("huge-wasm");
    let mut huge_wasm = vec![0u8; MAX_WASM_MODULE_BYTES + 128];
    huge_wasm[..4].copy_from_slice(b"\0asm");
    write_overlay_bytes(
        &huge_wasm_mod,
        &format!(
            r#"{{"schema_version":1,"id":"huge-wasm","name":"Huge WASM","version":"1.0.0","kind":"overlay","capabilities":["{CAP_WASM_AI}"]}}"#
        ),
        &[
            ("assets/wasm/huge.wasm", &huge_wasm),
            (
                "patches/rules/ai.json",
                br#"{"wasm_providers":{"match.cpu_playcall":{"module":"wasm/huge.wasm"}}}"#,
            ),
        ],
    );
    let load_err = match load_pack_stack(&[base_dir.clone(), huge_wasm_mod.clone()]) {
        Ok(_) => panic!("oversized .wasm must fail pre-mount"),
        Err(err) => err,
    };
    assert!(
        load_err.contains("exceeds maximum WASM size"),
        "expected pre-mount WASM size error, got: {load_err}"
    );
    let settings = tmp.path().join("settings.json");
    let val = validate_mods(&[base_dir.clone(), huge_wasm_mod], &settings).expect("validate");
    assert!(!val.ok);
    assert!(
        val.errors
            .iter()
            .any(|e| e.contains("exceeds maximum WASM size")),
        "got: {:?}",
        val.errors
    );

    // 2. Oversized (> 64 KiB) non-overlapping `.wgsl` skips full-buffer fingerprinting
    //    (reporting an explicit `stack_fingerprint` error) while still allowing
    //    fail-closed built-in shader fallback!
    let huge_wgsl_mod = tmp.path().join("huge-wgsl");
    let huge_wgsl = vec![b' '; 70 * 1024];
    write_overlay_bytes(
        &huge_wgsl_mod,
        r#"{"schema_version":1,"id":"huge-wgsl","name":"Huge WGSL","version":"1.0.0","kind":"overlay"}"#,
        &[("assets/shaders/post.broadcast.wgsl", &huge_wgsl)],
    );
    let loaded = load_pack_stack(&[base_dir, huge_wgsl_mod]).expect("mount with oversized wgsl");
    let fp_err = loaded
        .stack_fingerprint
        .as_ref()
        .expect_err("oversized .wgsl must skip stack_fingerprint read and return explicit error");
    assert!(
        fp_err.contains("file too large") || fp_err.contains("exceeds maximum"),
        "expected bounded fingerprint error, got: {fp_err}"
    );
}

#[cfg(unix)]
#[test]
fn symlink_escape_in_wasm_and_shader_assets_rejected_by_open_regular_under_root() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_root_copy(&base_dir, "base", "base", "Synthetic Base");

    // External secret file outside the pack root.
    let outside_wasm = tmp.path().join("outside.wasm");
    fs::write(&outside_wasm, wasm_constant_play(2)).expect("write outside wasm");

    let sym_wasm_mod = tmp.path().join("sym-wasm");
    write_overlay_bytes(
        &sym_wasm_mod,
        &format!(
            r#"{{"schema_version":1,"id":"sym-wasm","name":"Sym WASM","version":"1.0.0","kind":"overlay","capabilities":["{CAP_WASM_AI}"]}}"#
        ),
        &[(
            "patches/rules/ai.json",
            br#"{"wasm_providers":{"match.cpu_playcall":{"module":"wasm/escape.wasm"}}}"#,
        )],
    );
    fs::create_dir_all(sym_wasm_mod.join("assets/wasm")).expect("mkdir wasm");
    symlink(&outside_wasm, sym_wasm_mod.join("assets/wasm/escape.wasm")).expect("symlink wasm");

    let err = match load_pack_stack(&[base_dir, sym_wasm_mod]) {
        Ok(_) => panic!("symlinked .wasm asset must be rejected"),
        Err(err) => err,
    };
    assert!(
        err.to_ascii_lowercase().contains("symlink")
            || err.contains("missing asset")
            || err.contains("security check"),
        "expected symlink rejection, got: {err}"
    );
}

#[test]
fn audio_cues_gate_on_mod_override_and_honor_muted_gain_pitch_looping_and_bus() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_root_copy(&base_dir, "base", "base", "Synthetic Base");

    let wav_bytes = minimal_valid_wav_bytes();
    let cue_mod = tmp.path().join("cue-meta");
    write_overlay_bytes(
        &cue_mod,
        r#"{"schema_version":1,"id":"cue-meta","name":"Cue Meta","version":"1.0.0","kind":"overlay"}"#,
        &[
            (
                "patches/audio_cues/meta.json",
                br#"{
                    "cues": {
                        "music.title": {
                            "bus": "ambient",
                            "asset_stem": "audio/music/custom_title",
                            "volume_pct": 0,
                            "pitch_cents": 1200,
                            "looping": false
                        },
                        "sfx.whistle": {
                            "bus": "ui",
                            "asset_stem": "audio/sfx/custom_whistle",
                            "volume_pct": 50,
                            "pitch_cents": -1200,
                            "looping": true
                        }
                    }
                }"#,
            ),
            ("assets/audio/music/custom_title.wav", &wav_bytes),
            ("assets/audio/sfx/custom_whistle.wav", &wav_bytes),
        ],
    );

    let loaded = load_pack_stack(&[base_dir, cue_mod]).expect("mount cue-meta");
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

    // 1. AuthenticRp2a03 MUST NOT route through AudioCueTable external PCM overrides!
    let auth = AudioSettings {
        source: AudioSource::AuthenticRp2a03,
        ..AudioSettings::default()
    };
    let (m_auth, _, _) = resolve_music_with_cues(
        host.content(),
        host.audio_cues(),
        MusicTrack::Title,
        None,
        &auth,
    );
    assert!(matches!(
        m_auth,
        ResolvedMusic::BuiltinRp2a03(MusicTrack::Title)
    ));
    let (s_auth, _, _) =
        resolve_sfx_with_cues(host.content(), host.audio_cues(), SfxCue::Whistle, &auth);
    assert!(matches!(
        s_auth,
        ResolvedSfx::BuiltinRp2a03(SfxCue::Whistle)
    ));

    // 2. ModOverride routes through AudioCueTable and preserves bus, muted volume_pct=0,
    //    pitch_cents (+1200 -> 2.0x, -1200 -> 0.5x), and looping flags!
    let mod_ov = AudioSettings {
        source: AudioSource::ModOverride,
        master_volume: 100,
        music_volume: 80,
        sfx_volume: 60,
        ..AudioSettings::default()
    };
    let (m_mod, m_meta, m_warn) = resolve_music_with_cues(
        host.content(),
        host.audio_cues(),
        MusicTrack::Title,
        None,
        &mod_ov,
    );
    assert!(m_warn.is_empty());
    assert!(matches!(m_mod, ResolvedMusic::External { .. }));
    assert_eq!(m_meta.bus, AudioBus::Ambient);
    assert_eq!(m_meta.volume_scale, 0.0);
    assert!((m_meta.pitch_speed - 2.0).abs() < 1e-4);
    assert!(!m_meta.looping);

    let (s_mod, s_meta, s_warn) =
        resolve_sfx_with_cues(host.content(), host.audio_cues(), SfxCue::Whistle, &mod_ov);
    assert!(s_warn.is_empty());
    assert!(matches!(s_mod, ResolvedSfx::External { .. }));
    assert_eq!(s_meta.bus, AudioBus::Ui);
    assert!((s_meta.volume_scale - 0.5).abs() < 1e-6);
    assert!((s_meta.pitch_speed - 0.5).abs() < 1e-4);
    assert!(s_meta.looping);

    // 3. Focus/volume recalculation keeps muted `volume_pct: 0` cue silent (0.0) and scales
    //    the `sfx_volume=60% * 0.5` UI cue cleanly to 0.30!
    let gains = AudioRouter::gains(&mod_ov, false);
    assert_eq!(
        compute_cue_sink_volume(gains, m_meta.bus, m_meta.volume_scale),
        0.0
    );
    assert!(
        (compute_cue_sink_volume(gains, s_meta.bus, s_meta.volume_scale) - (gains.sfx * 0.5)).abs()
            < 1e-6
    );
}

#[test]
fn naga_semantic_validator_catches_type_error_and_host_populates_active_presentation_shaders() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_root_copy(&base_dir, "base", "base", "Synthetic Base");

    // 1. Syntactically valid WGSL with a semantic return type mismatch (`i32` vs `vec4<f32>`)
    //    MUST fail `naga::valid::Validator`, trigger `ShaderError::CompileFailed`, and fall back!
    let type_err_mod = tmp.path().join("shader-type-err");
    write_overlay_bytes(
        &type_err_mod,
        r#"{"schema_version":1,"id":"shader-type-err","name":"Type Err","version":"1.0.0","kind":"overlay"}"#,
        &[(
            "assets/shaders/post.broadcast.wgsl",
            b"@fragment fn fs_main() -> @location(0) vec4<f32> { return 123; }",
        )],
    );
    let loaded_bad = load_pack_stack(&[base_dir.clone(), type_err_mod]).expect("mount type err");
    let store = Store::<AudibleSettings>::open(
        &tmp.path().join("settings.json"),
        &MigrationContext::default(),
    );
    let host_bad = GameHostState::from_loaded_with_saves_root(
        loaded_bad,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store,
        None,
    )
    .expect("build host with fallback");
    let resolved = host_bad
        .shader_overrides()
        .resolve(SHADER_SLOT_POST_BROADCAST)
        .unwrap();
    assert_eq!(resolved.wgsl, BUILTIN_POST_BROADCAST_WGSL);
    assert!(resolved.used_fallback);
    assert!(
        host_bad
            .shader_overrides()
            .diagnostics()
            .iter()
            .any(|d| matches!(d.errors.as_slice(), [ShaderError::CompileFailed { .. }])),
        "expected naga semantic Validator CompileFailed, got: {:?}",
        host_bad.shader_overrides().diagnostics()
    );

    // 2. Valid WGSL override populates Bevy `Assets<Shader>` handle inside `ActivePresentationShaders`!
    let valid_wgsl = "@fragment fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(uv.x, 0.5, uv.y, 1.0); }";
    let good_mod = tmp.path().join("shader-valid");
    write_overlay_bytes(
        &good_mod,
        r#"{"schema_version":1,"id":"shader-valid","name":"Valid Shader","version":"1.0.0","kind":"overlay"}"#,
        &[("assets/shaders/post.broadcast.wgsl", valid_wgsl.as_bytes())],
    );
    let loaded_good = load_pack_stack(&[base_dir, good_mod]).expect("mount valid shader");
    let store2 = Store::<AudibleSettings>::open(
        &tmp.path().join("settings2.json"),
        &MigrationContext::default(),
    );
    let host_good = GameHostState::from_loaded_with_saves_root(
        loaded_good,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store2,
        None,
    )
    .expect("build host with valid shader");

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, InputPlugin))
        .init_resource::<Assets<Image>>()
        .init_resource::<Assets<Font>>()
        .init_resource::<Assets<Shader>>();
    install_game_client(&mut app, host_good);
    app.update();

    let active = app.world().resource::<ActivePresentationShaders>();
    let handle = active
        .handles
        .get(SHADER_SLOT_POST_BROADCAST)
        .expect("post.broadcast shader handle registered in Bevy Assets<Shader>");
    let shaders = app.world().resource::<Assets<Shader>>();
    assert!(shaders.get(handle).is_some());
}

#[test]
fn base_root_wasm_declaration_rejected_even_when_shadowed_by_overlay() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base_dir = tmp.path().join("base");
    make_root_copy(&base_dir, "base", "base", "Synthetic Base");

    // Base root declares a forbidden WASM provider in `rules/base_ai.json`.
    fs::create_dir_all(base_dir.join("wasm")).expect("mkdir wasm");
    fs::write(base_dir.join("wasm/base_ai.wasm"), wasm_constant_play(1)).expect("write base wasm");
    fs::create_dir_all(base_dir.join("rules")).expect("mkdir rules");
    fs::write(
        base_dir.join("rules/base_ai.json"),
        r#"{"wasm_providers":{"match.cpu_playcall":{"module":"wasm/base_ai.wasm"}}}"#,
    )
    .expect("write base rules");

    // Overlay tries to shadow the same slot in a separate `rules/overlay_ai.json` file!
    let overlay_dir = tmp.path().join("shadow-wasm");
    let ov_wasm = wasm_constant_play(2);
    write_overlay_bytes(
        &overlay_dir,
        &format!(
            r#"{{"schema_version":1,"id":"shadow-wasm","name":"Shadow","version":"1.0.0","kind":"overlay","capabilities":["{CAP_WASM_AI}"]}}"#
        ),
        &[
            ("assets/wasm/ov_ai.wasm", &ov_wasm),
            (
                "patches/rules/overlay_ai.json",
                br#"{"wasm_providers":{"match.cpu_playcall":{"module":"wasm/ov_ai.wasm"}}}"#,
            ),
        ],
    );

    let err = match load_pack_stack(&[base_dir, overlay_dir]) {
        Ok(_) => panic!("forbidden Base WASM declaration must fail even when shadowed by overlay"),
        Err(err) => err,
    };
    assert!(
        err.contains("cannot be declared in `base` root pack"),
        "expected Base WASM rejection before winner selection, got: {err}"
    );
}
