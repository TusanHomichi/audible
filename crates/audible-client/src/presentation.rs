//! Phase 4 presentation adapters (`kit-ui` + `kit-bevy-shell::presentation`):
//!
//! - [`ThemePalette`] with strict [`kit_ui::UiTrustZone::TrustedOverlay`]
//!   isolation for protected shell overlays (`F1` Help, `F2` Options,
//!   recovery/error dialogs) vs [`kit_ui::UiTrustZone::Moddable`] for
//!   pack-restylable viewport/HUD presentation.
//! - [`ShaderOverrides`] registering Audible's built-in presentation shader
//!   slots (`post.broadcast`, `field.overlay`) with bounded reads, static
//!   `kit-ui` validation, real `naga` WGSL compilation checks, and fail-closed
//!   fallback to built-in WGSL.
//! - Logical [`AudioCueTable`] resolution against mounted pack content using
//!   layer-first precedence across `.ogg` and `.wav` assets.

use std::io::Read;
use std::path::{Path, PathBuf};

use audible_schema::SHADERS_DIR;
use kit_bevy_shell::presentation::{ShaderOverrides, ThemePalette};
use kit_pack::loader::{AssetFile, Content};
use kit_pack::source::RelPath;
use kit_ui::{
    AudioCueTable, ResolvedAudioCue, Rgba8, ShaderLimits, ShaderSlotSpec, ShaderStage, ThemeError,
    ThemeLimits, ThemeSpec,
};

/// Built-in post-processing broadcast filter shader slot (`shaders/post.broadcast.wgsl`).
pub const SHADER_SLOT_POST_BROADCAST: &str = "post.broadcast";
/// Built-in 2D field HUD/overlay shader slot (`shaders/field.overlay.wgsl`).
pub const SHADER_SLOT_FIELD_OVERLAY: &str = "field.overlay";

/// Default trusted WGSL fragment shader for [`SHADER_SLOT_POST_BROADCAST`].
pub const BUILTIN_POST_BROADCAST_WGSL: &str = r#"
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(uv.x, uv.y, 0.0, 1.0);
}
"#;

/// Default trusted WGSL fragment shader for [`SHADER_SLOT_FIELD_OVERLAY`].
pub const BUILTIN_FIELD_OVERLAY_WGSL: &str = r#"
@fragment
fn fs_main(@location(0) color: vec4<f32>) -> @location(0) vec4<f32> {
    return color;
}
"#;

/// Immutable built-in theme for protected [`kit_ui::UiTrustZone::TrustedOverlay`]
/// shell screens (`F1` Help, `F2` Options, recovery/error panels).
#[must_use]
pub fn trusted_overlay_theme() -> ThemeSpec {
    let mut spec = ThemeSpec::default();
    spec.colors
        .insert("panel.bg".to_owned(), Rgba8::new(10, 15, 36, 235));
    spec.colors
        .insert("panel.border".to_owned(), Rgba8::new(242, 217, 77, 255));
    spec.colors
        .insert("text.primary".to_owned(), Rgba8::new(255, 255, 255, 255));
    spec.spacing.insert("panel.padding".to_owned(), 14);
    spec.borders.insert("panel.border_width".to_owned(), 2);
    spec
}

/// Built-in default theme for [`kit_ui::UiTrustZone::Moddable`] HUD, banner,
/// viewport backdrop, and scoreboard presentation before any pack overlay is
/// applied.
#[must_use]
pub fn default_moddable_theme() -> ThemeSpec {
    let mut spec = ThemeSpec::default();
    spec.colors
        .insert("viewport.bg".to_owned(), Rgba8::new(0, 0, 0, 255));
    spec.colors
        .insert("hud.bg".to_owned(), Rgba8::new(8, 16, 32, 230));
    spec.colors
        .insert("hud.border".to_owned(), Rgba8::new(240, 208, 64, 255));
    spec.colors
        .insert("hud.text".to_owned(), Rgba8::new(255, 255, 255, 255));
    spec.colors
        .insert("hud.accent".to_owned(), Rgba8::new(64, 224, 208, 255));
    spec.spacing.insert("hud.padding".to_owned(), 8);
    spec.borders.insert("hud.border_width".to_owned(), 2);
    spec
}

/// Constructs Audible's [`ThemePalette`] and optionally layers a pack-supplied
/// [`ThemeSpec`] onto [`kit_ui::UiTrustZone::Moddable`] while keeping
/// [`kit_ui::UiTrustZone::TrustedOverlay`] completely immutable.
///
/// # Errors
///
/// Returns [`ThemeError`]s if `overlay` violates [`ThemeLimits::default`].
pub fn build_theme_palette(overlay: Option<&ThemeSpec>) -> Result<ThemePalette, Vec<ThemeError>> {
    let mut palette = ThemePalette::new(trusted_overlay_theme(), default_moddable_theme());
    if let Some(theme) = overlay {
        palette.apply_mod_overlay(theme, &ThemeLimits::default())?;
    }
    Ok(palette)
}

/// Registers Audible's built-in presentation shader slots into an empty
/// [`ShaderOverrides`] resource.
#[must_use]
pub fn default_shader_overrides() -> ShaderOverrides {
    let mut overrides = ShaderOverrides::new();
    overrides.register_slot(ShaderSlotSpec {
        slot_id: SHADER_SLOT_POST_BROADCAST.to_owned(),
        stage: ShaderStage::FragmentPostProcess,
        fragment_entry: "fs_main".to_owned(),
        vertex_entry: None,
        builtin_wgsl: BUILTIN_POST_BROADCAST_WGSL.to_owned(),
    });
    overrides.register_slot(ShaderSlotSpec {
        slot_id: SHADER_SLOT_FIELD_OVERLAY.to_owned(),
        stage: ShaderStage::FragmentSprite,
        fragment_entry: "fs_main".to_owned(),
        vertex_entry: None,
        builtin_wgsl: BUILTIN_FIELD_OVERLAY_WGSL.to_owned(),
    });
    overrides
}

enum ShaderReadError {
    TooLarge { found: u64, max: usize },
    Io(String),
    InvalidUtf8(String),
}

fn read_bounded_shader_source(
    asset: &AssetFile<'_>,
    pack_root: Option<&Path>,
    max_bytes: usize,
) -> Result<String, ShaderReadError> {
    let bytes = if let Some(root) = pack_root
        && root.is_dir()
    {
        let segments: Vec<&str> = asset.file.segments().collect();
        let file = kit_io::open_regular_under_root(root, &segments).map_err(|err| {
            ShaderReadError::Io(format!("{}/{}: {err}", root.display(), asset.file))
        })?;
        if let Ok(meta) = file.metadata()
            && meta.len() > max_bytes as u64
        {
            return Err(ShaderReadError::TooLarge {
                found: meta.len(),
                max: max_bytes,
            });
        }
        let cap = (max_bytes as u64).saturating_add(1);
        let mut buf = Vec::new();
        file.take(cap).read_to_end(&mut buf).map_err(|err| {
            ShaderReadError::Io(format!("{}/{}: {err}", root.display(), asset.file))
        })?;
        if buf.len() > max_bytes {
            return Err(ShaderReadError::TooLarge {
                found: buf.len() as u64,
                max: max_bytes,
            });
        }
        buf
    } else {
        let buf = asset
            .read()
            .map_err(|err| ShaderReadError::Io(err.to_string()))?;
        if buf.len() > max_bytes {
            return Err(ShaderReadError::TooLarge {
                found: buf.len() as u64,
                max: max_bytes,
            });
        }
        buf
    };

    String::from_utf8(bytes).map_err(|err| ShaderReadError::InvalidUtf8(err.to_string()))
}

/// Validates and loads any pack-supplied `assets/shaders/<slot>.wgsl` overrides
/// from `content`, enforcing bounded reads, static `kit-ui` safety rules, and
/// real `naga` WGSL frontend parsing (`ShaderOverrides::mark_compile_failed` on
/// syntax/semantic errors), falling back fail-closed to built-in WGSL and
/// returning actionable diagnostics for every fallback.
#[must_use]
pub fn build_shader_overrides(
    content: &Content,
    pack_paths: &[PathBuf],
) -> (ShaderOverrides, Vec<String>) {
    let mut overrides = default_shader_overrides();
    let mut warnings = Vec::new();
    let limits = ShaderLimits::default();

    for slot_id in [SHADER_SLOT_POST_BROADCAST, SHADER_SLOT_FIELD_OVERLAY] {
        let Ok(rel) = RelPath::parse(&format!("{SHADERS_DIR}/{slot_id}.wgsl")) else {
            continue;
        };
        let Some(asset) = content.asset(&rel) else {
            continue;
        };
        let pack_root = pack_paths.get(asset.layer).map(PathBuf::as_path);
        let source = match read_bounded_shader_source(&asset, pack_root, limits.max_wgsl_bytes) {
            Ok(text) => text,
            Err(ShaderReadError::TooLarge { found, max }) => {
                warnings.push(format!(
                    "shader slot `{slot_id}` (pack `{}`) fell back to built-in WGSL: file size ({found} bytes) exceeds maximum of {max} bytes",
                    asset.pack
                ));
                continue;
            }
            Err(ShaderReadError::Io(err)) => {
                warnings.push(format!(
                    "shader slot `{slot_id}` (pack `{}`) fell back to built-in WGSL: I/O read failed: {err}",
                    asset.pack
                ));
                continue;
            }
            Err(ShaderReadError::InvalidUtf8(err)) => {
                warnings.push(format!(
                    "shader slot `{slot_id}` (pack `{}`) fell back to built-in WGSL: invalid UTF-8: {err}",
                    asset.pack
                ));
                continue;
            }
        };

        if let Ok(true) =
            overrides.apply_override(slot_id, asset.pack.clone(), source.clone(), &limits)
        {
            match naga::front::wgsl::parse_str(&source) {
                Ok(module) => {
                    let mut validator = naga::valid::Validator::new(
                        naga::valid::ValidationFlags::all(),
                        naga::valid::Capabilities::empty(),
                    );
                    if let Err(val_err) = validator.validate(&module) {
                        let _ =
                            overrides.mark_compile_failed(slot_id, val_err.emit_to_string(&source));
                    }
                }
                Err(parse_err) => {
                    let _ =
                        overrides.mark_compile_failed(slot_id, parse_err.emit_to_string(&source));
                }
            }
        }
    }

    for diag in overrides.diagnostics() {
        let detail = diag
            .errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        warnings.push(format!(
            "shader slot `{}` (pack `{}`) fell back to built-in WGSL: {detail}",
            diag.slot_id, diag.owner
        ));
    }

    (overrides, warnings)
}

/// Resolves logical audio cue `cue_id` against `content` using layer-first
/// precedence across `.ogg` and `.wav` assets (falling back to `fallback_stem`
/// when configured).
#[must_use]
pub fn resolve_audio_cue(
    table: &AudioCueTable,
    cue_id: &str,
    content: &Content,
) -> Option<ResolvedAudioCue> {
    table.resolve(cue_id, content, &["ogg", "wav"])
}
