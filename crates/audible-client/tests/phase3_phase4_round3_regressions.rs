//! Targeted Round 3 (final) regression tests for Phase 3 + Phase 4:
//! - `BoundedPackSource` enforces single-FD per-extension byte caps across
//!   discovered `mods inspect` / `mods validate` (never reading oversized `.wgsl`
//!   or `.wasm` files through unwrapped `DirectorySource`),
//! - post-discovery symlink escape rejected by `BoundedPackSource::read` for
//!   BOTH `.wasm` and `.wgsl` files,
//! - looping external SFX lifecycle replaces duplicate cues, caps active looping
//!   entities at `MAX_ACTIVE_LOOPING_SFX`, and despawns cleanly on `StopMusic`,
//! - active mod presentation shader overrides spawn real Bevy
//!   `MeshMaterial2d<BroadcastShaderMaterial>` / `FieldOverlayShaderMaterial`
//!   entities while built-in defaults leave the standard NES display untouched.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use audible_client::audio::{
    ActiveLoopingSfx, AudioBridgeState, MAX_ACTIVE_LOOPING_SFX, NsfTrackAsset, sync_audio_bridge,
};
use audible_client::game_host::{GameHostState, install_game_client};
use audible_client::league_load::{discover_default_catalog_with_fallback, load_pack_stack};
use audible_client::mod_runtime::CAP_WASM_AI;
use audible_client::mods_cli::{inspect_discovered_catalog, validate_discovered_catalog};
use audible_client::presentation::{
    BroadcastShaderMaterial, BroadcastShaderOverlay, FIELD_OVERLAY_SHADER_HANDLE,
    FieldOverlayShaderMaterial, FieldOverlayShaderQuad, POST_BROADCAST_SHADER_HANDLE,
};
use audible_core::{AudioEvent, SfxCue, StartupCondition};
use audible_schema::mount::BoundedPackSource;
use audible_schema::{AudibleSettings, AudioSource, MAX_WASM_MODULE_BYTES};
use bevy::input::InputPlugin;
use bevy::prelude::*;
use bevy::shader::ValidateShader;
use bevy::sprite_render::MeshMaterial2d;
use kit_bevy_shell::audio::PcmAudioAsset;
use kit_pack::source::{DirectorySource, PackSource, RelPath, SourceErrorKind};
use kit_settings::{MigrationContext, Store};
use kit_ui::ShaderLimits;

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

fn write_overlay_bytes(dir: &Path, manifest_json: &str, files: &[(&str, &[u8])]) {
    fs::create_dir_all(dir).expect("create overlay dir");
    fs::write(dir.join("mod.json"), manifest_json).expect("write overlay mod.json");
    for (rel, body) in files {
        let target = dir.join(rel);
        fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
        fs::write(&target, body).expect("write overlay file");
    }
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
        let sample: i16 = if i % 4 < 2 { 9000 } else { -9000 };
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

#[test]
fn discovered_mods_inspect_and_validate_enforce_bounded_pack_source_on_oversized_assets() {
    let tmp = tempfile::tempdir().expect("tempdir");

    // 1. Discovered workspace with `packs/sandbox` + enabled `mods/huge-wgsl` (> 64 KiB shader).
    let ws_wgsl = tmp.path().join("ws_wgsl");
    copy_dir_recursive(&sandbox_pack_dir(), &ws_wgsl.join("packs/sandbox"));
    let huge_wgsl = vec![b' '; ShaderLimits::default().max_wgsl_bytes + 512];
    write_overlay_bytes(
        &ws_wgsl.join("mods/huge-wgsl"),
        r#"{"schema_version":1,"id":"huge-wgsl","name":"Huge WGSL","version":"1.0.0","kind":"overlay"}"#,
        &[("assets/shaders/post.broadcast.wgsl", &huge_wgsl)],
    );
    let settings_wgsl = ws_wgsl.join("settings.json");
    fs::write(
        &settings_wgsl,
        r#"{"schema_version":1,"mods":{"root":"sandbox","entries":[{"id":"huge-wgsl","enabled":true}]}}"#,
    )
    .expect("write wgsl settings");

    let mut cat_wgsl = discover_default_catalog_with_fallback(&ws_wgsl, &[]);
    let report =
        inspect_discovered_catalog(&mut cat_wgsl, &settings_wgsl).expect("inspect discovered");
    assert!(report.ready, "plan should be ready: {:?}", report);
    assert!(
        report.stack_fingerprint.is_none(),
        "oversized .wgsl must not allocate and succeed fingerprinting"
    );
    let fp_err = report
        .stack_fingerprint_error
        .as_deref()
        .expect("expected bounded fingerprint error on discovered mods inspect");
    assert!(
        fp_err.contains("file too large"),
        "expected BoundedPackSource FileTooLarge error, got: {fp_err}"
    );

    // 2. Discovered workspace with `packs/sandbox` + enabled `mods/huge-wasm` (> 2 MiB WASM).
    let ws_wasm = tmp.path().join("ws_wasm");
    copy_dir_recursive(&sandbox_pack_dir(), &ws_wasm.join("packs/sandbox"));
    let mut huge_wasm = vec![0u8; MAX_WASM_MODULE_BYTES + 256];
    huge_wasm[..4].copy_from_slice(b"\0asm");
    write_overlay_bytes(
        &ws_wasm.join("mods/huge-wasm"),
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
    let settings_wasm = ws_wasm.join("settings.json");
    fs::write(
        &settings_wasm,
        r#"{"schema_version":1,"mods":{"root":"sandbox","entries":[{"id":"huge-wasm","enabled":true}]}}"#,
    )
    .expect("write wasm settings");

    let mut cat_wasm = discover_default_catalog_with_fallback(&ws_wasm, &[]);
    let val =
        validate_discovered_catalog(&mut cat_wasm, &settings_wasm).expect("validate discovered");
    assert!(!val.ok, "oversized WASM must fail discovered mods validate");
    assert!(
        val.errors
            .iter()
            .any(|e| e.contains("exceeds maximum WASM size") || e.contains("file too large")),
        "expected BoundedPackSource WASM size error, got: {:?}",
        val.errors
    );
}

#[cfg(unix)]
#[test]
fn bounded_pack_source_rejects_post_discovery_symlinks_for_both_wasm_and_wgsl() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().expect("tempdir");
    let pack_dir = tmp.path().join("sym-pack");
    write_overlay_bytes(
        &pack_dir,
        r#"{"schema_version":1,"id":"sym-pack","name":"Sym Pack","version":"1.0.0","kind":"overlay"}"#,
        &[
            ("assets/wasm/ai.wasm", b"\0asm\x01\0\0\0"),
            (
                "assets/shaders/post.broadcast.wgsl",
                b"@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
            ),
        ],
    );

    // Discovery/listing occurs BEFORE the symlinks are swapped in.
    let bounded = BoundedPackSource::new(Arc::new(DirectorySource::new(&pack_dir)));
    let listed = bounded.list().expect("list initial regular files");
    let wasm_rel = RelPath::parse("assets/wasm/ai.wasm").expect("wasm relpath");
    let wgsl_rel = RelPath::parse("assets/shaders/post.broadcast.wgsl").expect("wgsl relpath");
    assert!(listed.contains(&wasm_rel));
    assert!(listed.contains(&wgsl_rel));

    // Swap both files AFTER discovery with symlinks escaping the pack root!
    let outside_wasm = tmp.path().join("outside.wasm");
    let outside_wgsl = tmp.path().join("outside.wgsl");
    fs::write(&outside_wasm, b"\0asm\x01\0\0\0").expect("outside wasm");
    fs::write(&outside_wgsl, b"@fragment fn fs_main() {}").expect("outside wgsl");

    let wasm_path = pack_dir.join("assets/wasm/ai.wasm");
    let wgsl_path = pack_dir.join("assets/shaders/post.broadcast.wgsl");
    fs::remove_file(&wasm_path).expect("remove real wasm");
    fs::remove_file(&wgsl_path).expect("remove real wgsl");
    symlink(&outside_wasm, &wasm_path).expect("symlink wasm");
    symlink(&outside_wgsl, &wgsl_path).expect("symlink wgsl");

    let wasm_err = bounded
        .read(&wasm_rel)
        .expect_err("post-discovery symlinked .wasm MUST be rejected");
    assert!(
        matches!(wasm_err.kind, SourceErrorKind::Symlink),
        "expected SourceErrorKind::Symlink, got: {wasm_err:?}"
    );

    let wgsl_err = bounded
        .read(&wgsl_rel)
        .expect_err("post-discovery symlinked .wgsl MUST be rejected");
    assert!(
        matches!(wgsl_err.kind, SourceErrorKind::Symlink),
        "expected SourceErrorKind::Symlink, got: {wgsl_err:?}"
    );

    // Also verify oversized regular file rejection directly on BoundedPackSource::read.
    fs::remove_file(&wgsl_path).expect("remove wgsl symlink");
    fs::write(
        &wgsl_path,
        vec![b' '; ShaderLimits::default().max_wgsl_bytes + 1],
    )
    .expect("write huge wgsl");
    let size_err = bounded
        .read(&wgsl_rel)
        .expect_err("oversized .wgsl MUST be rejected by BoundedPackSource");
    assert!(
        matches!(
            size_err.kind,
            SourceErrorKind::Io(io::ErrorKind::FileTooLarge)
        ),
        "expected SourceErrorKind::Io(FileTooLarge), got: {size_err:?}"
    );
}

#[test]
fn looping_sfx_replaces_same_cue_caps_active_entities_and_despawns_on_stop_music() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let wav = minimal_valid_wav_bytes();

    // Configure 10 distinct SFX cues as `looping: true` so we can verify:
    // 1) re-triggering the same cue replaces the old entity (count stays 1),
    // 2) triggering > MAX_ACTIVE_LOOPING_SFX distinct cues caps count at MAX_ACTIVE_LOOPING_SFX,
    // 3) AudioEvent::StopMusic despawns all active looping SFX entities.
    let all_cues = SfxCue::ALL;
    let mut cues_map = serde_json::Map::new();
    for cue in all_cues {
        cues_map.insert(
            format!("sfx.{}", cue.asset_stem()),
            serde_json::json!({
                "bus": "sfx",
                "asset_stem": "audio/sfx/loop_tone",
                "volume_pct": 80,
                "pitch_cents": 0,
                "looping": true
            }),
        );
    }
    let cue_json = serde_json::to_vec(&serde_json::json!({ "cues": cues_map })).unwrap();

    let loop_mod = tmp.path().join("loop-sfx");
    write_overlay_bytes(
        &loop_mod,
        r#"{"schema_version":1,"id":"loop-sfx","name":"Loop SFX","version":"1.0.0","kind":"overlay"}"#,
        &[
            ("patches/audio_cues/loops.json", &cue_json),
            ("assets/audio/sfx/loop_tone.wav", &wav),
        ],
    );

    let loaded = load_pack_stack(&[sandbox_pack_dir(), loop_mod]).expect("mount loop-sfx");
    let settings_path = tmp.path().join("settings.json");
    let mut store = Store::<AudibleSettings>::open(&settings_path, &MigrationContext::default());
    store.edit(|s| {
        s.game.audio.source = AudioSource::ModOverride;
    });
    let host = GameHostState::from_loaded_with_saves_root(
        loaded,
        tmp.path().join("saves"),
        StartupCondition::ValidExisting,
        store,
        None,
    )
    .expect("build host");

    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .init_resource::<AudioBridgeState>()
        .init_resource::<Assets<NsfTrackAsset>>()
        .init_resource::<Assets<PcmAudioAsset>>()
        .insert_resource(host)
        .add_systems(Update, sync_audio_bridge);

    // Drain initial startup audio events before testing SFX lifecycle.
    app.update();

    // 1. Trigger the SAME looping cue 5 times -> only 1 ActiveLoopingSfx entity exists!
    for _ in 0..5 {
        app.world_mut()
            .resource_mut::<GameHostState>()
            .push_audio_event(AudioEvent::PlaySfx(SfxCue::Whistle));
        app.update();
    }
    let whistle_entities: Vec<SfxCue> = {
        let world = app.world_mut();
        let mut q = world.query::<&ActiveLoopingSfx>();
        q.iter(world).map(|c| c.0).collect()
    };
    assert_eq!(whistle_entities, vec![SfxCue::Whistle]);

    // 2. Trigger 10 distinct looping cues -> bounded strictly by MAX_ACTIVE_LOOPING_SFX (8)!
    for cue in all_cues {
        app.world_mut()
            .resource_mut::<GameHostState>()
            .push_audio_event(AudioEvent::PlaySfx(cue));
        app.update();
    }
    let active_count = {
        let world = app.world_mut();
        let mut q = world.query::<&ActiveLoopingSfx>();
        q.iter(world).count()
    };
    assert_eq!(
        active_count, MAX_ACTIVE_LOOPING_SFX,
        "active looping SFX must be capped at MAX_ACTIVE_LOOPING_SFX"
    );

    // 3. StopMusic despawns all active looping SFX entities cleanly!
    app.world_mut()
        .resource_mut::<GameHostState>()
        .push_audio_event(AudioEvent::StopMusic);
    app.update();
    let remaining = {
        let world = app.world_mut();
        let mut q = world.query::<&ActiveLoopingSfx>();
        q.iter(world).count()
    };
    assert_eq!(
        remaining, 0,
        "StopMusic must clear all looping SFX entities"
    );
}

#[test]
fn presentation_shader_overrides_spawn_material2d_overlay_only_when_mod_active() {
    let tmp = tempfile::tempdir().expect("tempdir");

    // Case A: Built-in default shaders only -> NO Material2d overlay entities spawned!
    let loaded_builtin = load_pack_stack(&[sandbox_pack_dir()]).expect("mount sandbox");
    let store_a = Store::<AudibleSettings>::open(
        &tmp.path().join("settings_a.json"),
        &MigrationContext::default(),
    );
    let host_a = GameHostState::from_loaded_with_saves_root(
        loaded_builtin,
        tmp.path().join("saves_a"),
        StartupCondition::ValidExisting,
        store_a,
        None,
    )
    .expect("host builtin");

    let mut app_a = App::new();
    app_a
        .add_plugins((MinimalPlugins, InputPlugin))
        .init_resource::<Assets<Image>>()
        .init_resource::<Assets<Font>>()
        .init_resource::<Assets<Shader>>()
        .init_resource::<Assets<Mesh>>()
        .init_resource::<Assets<BroadcastShaderMaterial>>()
        .init_resource::<Assets<FieldOverlayShaderMaterial>>();
    install_game_client(&mut app_a, host_a);
    app_a.update();

    let (broadcast_a, field_a) = {
        let world = app_a.world_mut();
        let b = world
            .query::<(
                &BroadcastShaderOverlay,
                &MeshMaterial2d<BroadcastShaderMaterial>,
            )>()
            .iter(world)
            .count();
        let f = world
            .query::<(
                &FieldOverlayShaderQuad,
                &MeshMaterial2d<FieldOverlayShaderMaterial>,
            )>()
            .iter(world)
            .count();
        (b, f)
    };
    assert_eq!(
        broadcast_a, 0,
        "built-in shader must not spawn broadcast overlay"
    );
    assert_eq!(field_a, 0, "built-in shader must not spawn field overlay");

    // Case B: Active mod overrides for BOTH `post.broadcast` and `field.overlay` ->
    // spawns Material2d overlay entities and binds validated WGSL to the static handles!
    let valid_broadcast = "@fragment fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(uv.x, 0.25, uv.y, 1.0); }";
    let valid_field = "@fragment fn fs_main(@location(0) color: vec4<f32>) -> @location(0) vec4<f32> { return vec4<f32>(color.rgb, 0.5); }";
    let shader_mod = tmp.path().join("shader-mod");
    write_overlay_bytes(
        &shader_mod,
        r#"{"schema_version":1,"id":"shader-mod","name":"Shader Mod","version":"1.0.0","kind":"overlay"}"#,
        &[
            (
                "assets/shaders/post.broadcast.wgsl",
                valid_broadcast.as_bytes(),
            ),
            ("assets/shaders/field.overlay.wgsl", valid_field.as_bytes()),
        ],
    );
    let loaded_mod = load_pack_stack(&[sandbox_pack_dir(), shader_mod]).expect("mount shader mod");
    let store_b = Store::<AudibleSettings>::open(
        &tmp.path().join("settings_b.json"),
        &MigrationContext::default(),
    );
    let host_b = GameHostState::from_loaded_with_saves_root(
        loaded_mod,
        tmp.path().join("saves_b"),
        StartupCondition::ValidExisting,
        store_b,
        None,
    )
    .expect("host shader mod");

    let mut app_b = App::new();
    app_b
        .add_plugins((MinimalPlugins, InputPlugin))
        .init_resource::<Assets<Image>>()
        .init_resource::<Assets<Font>>()
        .init_resource::<Assets<Shader>>()
        .init_resource::<Assets<Mesh>>()
        .init_resource::<Assets<BroadcastShaderMaterial>>()
        .init_resource::<Assets<FieldOverlayShaderMaterial>>();
    install_game_client(&mut app_b, host_b);
    app_b.update();

    let (broadcast_b, field_b) = {
        let world = app_b.world_mut();
        let b = world
            .query::<(
                &BroadcastShaderOverlay,
                &Mesh2d,
                &MeshMaterial2d<BroadcastShaderMaterial>,
            )>()
            .iter(world)
            .count();
        let f = world
            .query::<(
                &FieldOverlayShaderQuad,
                &Mesh2d,
                &MeshMaterial2d<FieldOverlayShaderMaterial>,
            )>()
            .iter(world)
            .count();
        (b, f)
    };
    assert_eq!(
        broadcast_b, 1,
        "active mod broadcast shader must spawn 1 Material2d overlay"
    );
    assert_eq!(
        field_b, 1,
        "active mod field shader must spawn 1 Material2d overlay"
    );

    let shaders = app_b.world().resource::<Assets<Shader>>();
    let broadcast_shader = shaders
        .get(&POST_BROADCAST_SHADER_HANDLE)
        .expect("POST_BROADCAST_SHADER_HANDLE must be populated in Assets<Shader>");
    assert!(
        matches!(broadcast_shader.validate_shader, ValidateShader::Enabled),
        "pack-provided post.broadcast shader must enforce ValidateShader::Enabled"
    );
    let field_shader = shaders
        .get(&FIELD_OVERLAY_SHADER_HANDLE)
        .expect("FIELD_OVERLAY_SHADER_HANDLE must be populated in Assets<Shader>");
    assert!(
        matches!(field_shader.validate_shader, ValidateShader::Enabled),
        "pack-provided field.overlay shader must enforce ValidateShader::Enabled"
    );
}
