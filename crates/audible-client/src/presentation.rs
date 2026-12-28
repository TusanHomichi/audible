//! Phase 4 presentation adapters (`kit-ui` + `kit-bevy-shell::presentation`):
//!
//! - [`ThemePalette`] with strict [`UiTrustZone::TrustedOverlay`] isolation for
//!   protected shell overlays (`F1` Help, `F2` Options, recovery/error dialogs)
//!   vs [`UiTrustZone::Moddable`] for pack-restylable HUD/scoreboard UI.
//! - [`ShaderOverrides`] registering Audible's built-in presentation shader
//!   slots (`post.broadcast`, `field.overlay`) with fail-closed validation of
//!   pack `assets/shaders/<slot>.wgsl` overrides.
//! - Logical [`AudioCueTable`] resolution against mounted pack content using
//!   layer-first precedence across `.ogg` and `.wav` assets.

use audible_schema::SHADERS_DIR;
use kit_bevy_shell::presentation::{ShaderOverrides, ThemePalette};
use kit_pack::loader::Content;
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
/// and scoreboard presentation before any pack overlay is applied.
#[must_use]
pub fn default_moddable_theme() -> ThemeSpec {
    let mut spec = ThemeSpec::default();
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

/// Validates and loads any pack-supplied `assets/shaders/<slot>.wgsl` overrides
/// from `content`, falling back fail-closed to built-in WGSL and recording
/// structured [`kit_ui::ShaderDiagnostic`]s on invalid or unreadable shaders.
#[must_use]
pub fn build_shader_overrides(content: &Content) -> ShaderOverrides {
    let mut overrides = default_shader_overrides();
    let limits = ShaderLimits::default();
    for slot_id in [SHADER_SLOT_POST_BROADCAST, SHADER_SLOT_FIELD_OVERLAY] {
        let Ok(rel) = RelPath::parse(&format!("{SHADERS_DIR}/{slot_id}.wgsl")) else {
            continue;
        };
        let Some(asset) = content.asset(&rel) else {
            continue;
        };
        let source = match asset.read() {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(_) => "\0".to_owned(),
            },
            Err(_) => "\0".to_owned(),
        };
        let _ = overrides.apply_override(slot_id, asset.pack.clone(), source, &limits);
    }
    overrides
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
