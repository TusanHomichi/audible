//! Phase 4 presentation adapters (`kit-ui` + `kit-bevy-shell::presentation`):
//!
//! - [`ThemePalette`] with strict [`kit_ui::UiTrustZone::TrustedOverlay`]
//!   isolation for protected shell overlays (`F1` Help, `F2` Options,
//!   recovery/error dialogs) vs [`kit_ui::UiTrustZone::Moddable`] for
//!   pack-restylable viewport/HUD presentation.
//! - [`ShaderOverrides`] registering Audible's built-in presentation shader
//!   slots (`post.broadcast`, `field.overlay`) with single-FD bounded reads via
//!   [`audible_schema::mount::BoundedPackSource`], static `kit-ui` validation,
//!   full `naga` WGSL parsing + semantic validation, fail-closed fallback to
//!   built-in WGSL, and Bevy [`Material2d`] bindings for active mod overrides.
//! - Logical [`AudioCueTable`] resolution against mounted pack content using
//!   layer-first precedence across `.ogg` and `.wav` assets.

use std::collections::BTreeMap;
use std::io;

use audible_core::{NES_HEIGHT, NES_WIDTH};
use audible_schema::SHADERS_DIR;
use bevy::asset::uuid_handle;
use bevy::prelude::*;
use bevy::render::render_resource::AsBindGroup;
use bevy::shader::{ShaderRef, ValidateShader};
use bevy::sprite_render::{AlphaMode2d, Material2d, MeshMaterial2d};
use kit_bevy_shell::presentation::{ShaderOverrides, ThemePalette};
use kit_pack::loader::Content;
use kit_pack::source::{RelPath, SourceErrorKind};
use kit_ui::{
    AudioCueTable, ResolvedAudioCue, Rgba8, ShaderLimits, ShaderSlotSpec, ShaderStage, ThemeError,
    ThemeLimits, ThemeSpec,
};

use crate::game_host::NesDisplaySurface;

/// Built-in post-processing broadcast filter shader slot (`shaders/post.broadcast.wgsl`).
pub const SHADER_SLOT_POST_BROADCAST: &str = "post.broadcast";
/// Built-in 2D field HUD/overlay shader slot (`shaders/field.overlay.wgsl`).
pub const SHADER_SLOT_FIELD_OVERLAY: &str = "field.overlay";

/// Stable Bevy [`Shader`] asset handle bound by [`BroadcastShaderMaterial`]
/// for [`SHADER_SLOT_POST_BROADCAST`].
pub const POST_BROADCAST_SHADER_HANDLE: Handle<Shader> =
    uuid_handle!("5d47b1f0-6a9c-4c88-8b2f-710c2e6f3101");

/// Stable Bevy [`Shader`] asset handle bound by [`FieldOverlayShaderMaterial`]
/// for [`SHADER_SLOT_FIELD_OVERLAY`].
pub const FIELD_OVERLAY_SHADER_HANDLE: Handle<Shader> =
    uuid_handle!("6e58c201-7bad-4d99-9c30-821d3f704202");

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

/// Bevy [`Material2d`] consuming the validated mod WGSL shader bound at
/// [`POST_BROADCAST_SHADER_HANDLE`] over the live `256 x 240` NES framebuffer.
#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub struct BroadcastShaderMaterial {
    /// Live NES RGB24 display image texture bound for post-process sampling.
    #[texture(0)]
    #[sampler(1)]
    pub screen: Handle<Image>,
}

impl Material2d for BroadcastShaderMaterial {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Handle(POST_BROADCAST_SHADER_HANDLE)
    }

    fn alpha_mode(&self) -> AlphaMode2d {
        AlphaMode2d::Blend
    }
}

/// Bevy [`Material2d`] consuming the validated mod WGSL shader bound at
/// [`FIELD_OVERLAY_SHADER_HANDLE`] as an alpha-blended field overlay pass.
#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub struct FieldOverlayShaderMaterial {
    /// Live NES RGB24 display image texture bound for field-overlay sampling.
    #[texture(0)]
    #[sampler(1)]
    pub screen: Handle<Image>,
}

impl Material2d for FieldOverlayShaderMaterial {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Handle(FIELD_OVERLAY_SHADER_HANDLE)
    }

    fn alpha_mode(&self) -> AlphaMode2d {
        AlphaMode2d::Blend
    }
}

/// Marker component for the active `post.broadcast` [`Material2d`] overlay
/// entity spawned when a mod provides a validated override for
/// [`SHADER_SLOT_POST_BROADCAST`].
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct BroadcastShaderOverlay;

/// Marker component for the active `field.overlay` [`Material2d`] overlay
/// entity spawned when a mod provides a validated override for
/// [`SHADER_SLOT_FIELD_OVERLAY`].
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldOverlayShaderQuad;

/// Active Bevy [`Shader`] asset handles populated from validated
/// [`ShaderOverrides`] slots (`post.broadcast`, `field.overlay`).
#[derive(Resource, Debug, Clone, Default)]
pub struct ActivePresentationShaders {
    /// Registered `Shader` handles keyed by slot identifier.
    pub handles: BTreeMap<String, Handle<Shader>>,
}

/// Startup system populating [`Assets<Shader>`] at Audible's static shader
/// handles and spawning [`Material2d`] overlay quads ONLY when a pack supplies
/// a validated mod override (leaving the default NES pixel sprite untouched
/// when built-in shaders are active).
#[allow(clippy::too_many_arguments)]
pub(crate) fn setup_presentation_shaders(
    mut commands: Commands,
    overrides: Res<ShaderOverrides>,
    shaders: Option<ResMut<Assets<Shader>>>,
    mut meshes: Option<ResMut<Assets<Mesh>>>,
    mut broadcast_materials: Option<ResMut<Assets<BroadcastShaderMaterial>>>,
    mut field_materials: Option<ResMut<Assets<FieldOverlayShaderMaterial>>>,
    nes_surface: Option<Res<NesDisplaySurface>>,
) {
    let mut active = ActivePresentationShaders::default();
    if let Some(mut shader_assets) = shaders {
        for (slot_id, static_handle) in [
            (SHADER_SLOT_POST_BROADCAST, POST_BROADCAST_SHADER_HANDLE),
            (SHADER_SLOT_FIELD_OVERLAY, FIELD_OVERLAY_SHADER_HANDLE),
        ] {
            if let Some(resolved) = overrides.resolve(slot_id) {
                let mut shader = Shader::from_wgsl(
                    resolved.wgsl.to_owned(),
                    format!("audible://shaders/{slot_id}.wgsl"),
                );
                if resolved.owner.is_some() {
                    // Never skip WebGPU/Naga runtime safety checks for pack-provided mod shaders.
                    shader.validate_shader = ValidateShader::Enabled;
                }
                let _ = shader_assets.insert(&static_handle, shader);
                active.handles.insert(slot_id.to_owned(), static_handle);
            }
        }
    }

    if let (Some(surface), Some(meshes_res)) = (nes_surface.as_ref(), meshes.as_deref_mut()) {
        if let Some(resolved) = overrides.resolve(SHADER_SLOT_POST_BROADCAST)
            && resolved.owner.is_some()
            && let Some(materials) = broadcast_materials.as_deref_mut()
        {
            commands.spawn((
                BroadcastShaderOverlay,
                Mesh2d(meshes_res.add(Rectangle::new(NES_WIDTH as f32, NES_HEIGHT as f32))),
                MeshMaterial2d(materials.add(BroadcastShaderMaterial {
                    screen: surface.image.clone(),
                })),
                Transform::from_xyz(0.0, 0.0, 1.0),
            ));
        }

        if let Some(resolved) = overrides.resolve(SHADER_SLOT_FIELD_OVERLAY)
            && resolved.owner.is_some()
            && let Some(materials) = field_materials.as_deref_mut()
        {
            commands.spawn((
                FieldOverlayShaderQuad,
                Mesh2d(meshes_res.add(Rectangle::new(NES_WIDTH as f32, NES_HEIGHT as f32))),
                MeshMaterial2d(materials.add(FieldOverlayShaderMaterial {
                    screen: surface.image.clone(),
                })),
                Transform::from_xyz(0.0, 0.0, 1.5),
            ));
        }
    }

    commands.insert_resource(active);
}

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

/// Validates and loads any pack-supplied `assets/shaders/<slot>.wgsl` overrides
/// from `content`, enforcing single-FD bounded reads via
/// [`audible_schema::mount::BoundedPackSource`], static `kit-ui` safety rules,
/// and full `naga` WGSL frontend parsing + semantic validation
/// (`ShaderOverrides::mark_compile_failed` on syntax or type errors), falling
/// back fail-closed to built-in WGSL and returning actionable diagnostics for
/// every fallback.
#[must_use]
pub fn build_shader_overrides(content: &Content) -> (ShaderOverrides, Vec<String>) {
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
        let bytes = match asset.read() {
            Ok(bytes) => {
                if bytes.len() > limits.max_wgsl_bytes {
                    warnings.push(format!(
                        "shader slot `{slot_id}` (pack `{}`) fell back to built-in WGSL: file size ({} bytes) exceeds maximum of {} bytes",
                        asset.pack,
                        bytes.len(),
                        limits.max_wgsl_bytes
                    ));
                    continue;
                }
                bytes
            }
            Err(err) if matches!(err.kind, SourceErrorKind::Io(io::ErrorKind::FileTooLarge)) => {
                warnings.push(format!(
                    "shader slot `{slot_id}` (pack `{}`) fell back to built-in WGSL: file size exceeds maximum of {} bytes ({err})",
                    asset.pack, limits.max_wgsl_bytes
                ));
                continue;
            }
            Err(err) => {
                warnings.push(format!(
                    "shader slot `{slot_id}` (pack `{}`) fell back to built-in WGSL: I/O read failed: {err}",
                    asset.pack
                ));
                continue;
            }
        };
        let source = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(err) => {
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
