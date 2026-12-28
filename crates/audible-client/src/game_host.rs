//! Windowed and headless Bevy 0.20.1 game host driving
//! [`audible_core::GameSession`] at 60 Hz (`DEFAULT_FIXED_HZ`), presenting its
//! native `256 x 240` NES PPU framebuffer via `kit-viewport` (1:1 integer-scaled
//! by default), rendering `F1`/`F2` overlays with `kit-bevy-shell`'s pixel font,
//! and persisting settings through `kit-settings`.

use std::collections::BTreeMap;
use std::num::{NonZeroU32, NonZeroU64};
use std::path::PathBuf;
use std::sync::Arc;

use audible_core::{
    AudioEvent, FrameBuffer, GameSession, LeagueData, MatchRules, NES_HEIGHT, NES_WIDTH,
    StartupCondition, VanillaRules,
};
use audible_schema::{AspectMode, AudibleSettings, ScalingFilter};
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ClearColorConfig, Viewport};
use bevy::prelude::*;
use bevy::render::view::{DebandDither, Msaa, Tonemapping};
use bevy::window::{MonitorSelection, PrimaryWindow, WindowMode};
use kit_bevy_host::{DEFAULT_FIXED_HZ, PixelDisplaySpec, Rgb24Surface, spawn_pixel_display};
use kit_bevy_shell::presentation::{ShaderOverrides, ThemePalette};
use kit_bevy_shell::window::{WindowSpec, quit_shortcut_pressed};
use kit_bevy_shell::{PixelFont, PixelFontMeta};
use kit_pack::loader::{Content, StackFingerprint};
use kit_pack::saves::SavePlan;
use kit_settings::{MigrationScan, Settings, Store};
use kit_ui::{AudioCueTable, ResolvedAudioCue, UiTrustZone};
use kit_viewport::{Scaling, Size, fit_rect, window_pixels};

use crate::KeyBindings;
use crate::audio;
use crate::league_load::{
    LoadedLeague, audible_reserved_roots, discover_default_catalog, invalid_installed_root_error,
    load_catalog_plan, open_explicit_pack_catalog,
};
use crate::mod_runtime::{AudibleModRuntime, PackMatchRules};
use crate::presentation::{
    SHADER_SLOT_FIELD_OVERLAY, SHADER_SLOT_POST_BROADCAST, build_shader_overrides,
    build_theme_palette, default_shader_overrides, resolve_audio_cue,
};

/// Pixel font metadata for Audible's desktop shell overlays.
const PIXEL_FONT_META: PixelFontMeta<'static> = PixelFontMeta {
    family_name: "Audible Pixel",
    unique_id: "Audible Pixel 1.0",
    postscript_name: "AudiblePixel",
    vendor_tag: *b"AUDB",
};

/// Minimum initial integer window scale (`256 x 240`).
pub const MIN_WINDOW_SCALE: u8 = 1;
/// Default initial integer window scale (`3x` -> `768 x 720`).
pub const DEFAULT_WINDOW_SCALE: u8 = 3;
/// Maximum initial integer window scale (`2048 x 1920`).
pub const MAX_WINDOW_SCALE: u8 = 8;

/// Launch configuration for the interactive Bevy 0.20.1 desktop window.
#[derive(Debug, Clone)]
pub struct WindowLaunchConfig {
    /// Content pack directories in load order (`packs/base` or `packs/sandbox` when empty).
    pub packs: Vec<PathBuf>,
    /// Optional explicit `settings.json` path (defaults to `settings.json` in CWD).
    pub settings_path: PathBuf,
    /// Root directory for isolated save profiles and mod state sidecars (defaults to `saves`).
    pub saves_root: PathBuf,
    /// Startup save condition for the verified [`audible_core::StartMachine`] sequence.
    pub condition: StartupCondition,
    /// Optional integer window scale override (`1..=8`).
    pub scale_override: Option<u8>,
    /// Optional finite presented frame cap (for bounded headless/Xvfb verification).
    pub max_frames: Option<NonZeroU64>,
    /// Disable OS audio device output (used automatically when `max_frames` is set).
    pub mute_device: bool,
}

impl Default for WindowLaunchConfig {
    fn default() -> Self {
        Self {
            packs: Vec::new(),
            settings_path: PathBuf::from(kit_settings::SETTINGS_FILE),
            saves_root: PathBuf::from("saves"),
            condition: StartupCondition::ValidExisting,
            scale_override: None,
            max_frames: None,
            mute_device: false,
        }
    }
}

/// Computes exact initial window pixel dimensions as an integer multiple of `256 x 240`.
#[must_use]
pub const fn nes_window_pixel_size(scale: u8) -> (u32, u32) {
    window_pixels(
        (NES_WIDTH as u32, NES_HEIGHT as u32),
        scale,
        MIN_WINDOW_SCALE,
        MAX_WINDOW_SCALE,
    )
}

/// Computes the centered physical [`Viewport`] for Audible's `256 x 240` NES
/// framebuffer using `kit_viewport::fit_rect`.
///
/// Defaults to `AspectMode::SquarePixels` + `ScalingFilter::Integer` (exact 1:1
/// pixel multiples inside pure black bars). Falls back to aspect-preserving fit
/// if the window is smaller than `256 x 240` so wgpu viewport bounds are never
/// exceeded.
#[must_use]
pub fn compute_nes_viewport(
    physical_size: UVec2,
    aspect: AspectMode,
    scaling: ScalingFilter,
) -> Option<Viewport> {
    let reference =
        Size::new(NES_WIDTH as f32, NES_HEIGHT as f32).with_pixel_aspect_x(aspect.pixel_aspect_x());
    let kit_scaling = match scaling {
        ScalingFilter::Integer => Scaling::Integer,
        _ => Scaling::Fit { min_scale: 0.1 },
    };
    let rect = fit_rect(
        (physical_size.x, physical_size.y),
        reference,
        kit_scaling,
        0.1,
    )?;
    Some(Viewport {
        physical_position: UVec2::new(rect.x, rect.y),
        physical_size: UVec2::new(rect.width, rect.height),
        ..default()
    })
}

/// Bevy ECS resource owning Audible's live [`GameSession`], `256 x 240` software
/// PPU framebuffer, settings store, and desktop shell overlay state.
#[derive(Resource)]
pub struct GameHostState {
    session: GameSession,
    framebuffer: FrameBuffer,
    bindings: KeyBindings,
    content: Option<Content>,
    save_plan: Option<SavePlan>,
    saves_root: PathBuf,
    stack_fingerprint: Option<StackFingerprint>,
    stack_fingerprint_error: Option<String>,
    mod_runtime: AudibleModRuntime,
    theme_palette: ThemePalette,
    shader_overrides: ShaderOverrides,
    audio_cues: AudioCueTable,
    settings_store: Store<AudibleSettings>,
    frame_dirty: bool,
    show_help: bool,
    show_options: bool,
    options_row: usize,
    fixed_steps: u64,
    presented_frames: u64,
    max_frames: Option<NonZeroU64>,
    exit_sent: bool,
}

impl GameHostState {
    /// Creates a pack-free live host state (for example Minimal League fallback
    /// or synthetic unit tests). Pack-backed launches must use
    /// [`Self::from_loaded`] so save isolation and fingerprint diagnostics are
    /// never silently discarded.
    #[must_use]
    pub fn new(
        league: LeagueData,
        condition: StartupCondition,
        settings_store: Store<AudibleSettings>,
        max_frames: Option<NonZeroU64>,
    ) -> Self {
        let theme_palette = build_theme_palette(None).expect("built-in Audible theme is valid");
        Self::with_pack_metadata(
            league,
            Arc::new(VanillaRules),
            None,
            None,
            PathBuf::from("saves"),
            None,
            None,
            AudibleModRuntime::empty(),
            theme_palette,
            default_shader_overrides(),
            AudioCueTable::default(),
            condition,
            settings_store,
            max_frames,
        )
    }

    /// Creates a live host state directly from a [`LoadedLeague`], retaining
    /// its precomputed save isolation [`SavePlan`], deterministic
    /// [`StackFingerprint`] (or explicit fingerprint error), compiled `kit-expr`
    /// gameplay rules, and `kit-runtime` / `kit-script` mod runtime.
    ///
    /// Declarative pack hooks and scripts from `rules/*.json` are installed
    /// atomically, `HookPhase::Register` runs at startup, and the shared
    /// provider slot and runtime diagnostics sink connect [`AudibleModRuntime`]
    /// to [`GameSession`]'s live [`MatchRules`].
    ///
    /// # Errors
    ///
    /// Returns a diagnostic if building the pack order graph or installing
    /// declarative pack hooks/scripts fails.
    pub fn from_loaded(
        loaded: LoadedLeague,
        condition: StartupCondition,
        settings_store: Store<AudibleSettings>,
        max_frames: Option<NonZeroU64>,
    ) -> Result<Self, String> {
        Self::from_loaded_with_saves_root(
            loaded,
            PathBuf::from("saves"),
            condition,
            settings_store,
            max_frames,
        )
    }

    /// Like [`Self::from_loaded`], binding mod-state sidecar persistence to an
    /// explicit `saves_root` directory (isolated per [`SavePlan::scope`]).
    ///
    /// # Errors
    ///
    /// Returns a diagnostic if building the pack order graph or installing
    /// declarative pack hooks/scripts fails.
    pub fn from_loaded_with_saves_root(
        loaded: LoadedLeague,
        saves_root: PathBuf,
        condition: StartupCondition,
        settings_store: Store<AudibleSettings>,
        max_frames: Option<NonZeroU64>,
    ) -> Result<Self, String> {
        let mut mod_runtime = AudibleModRuntime::from_content(&loaded.content, loaded.pack_grants)
            .map_err(|err| format!("mod runtime order graph failed: {err}"))?;
        if let Err(err) = mod_runtime.load_mod_state(&saves_root, &loaded.save_plan) {
            warn!("failed to load persisted mod state (persistence locked fail-closed): {err}");
        }
        mod_runtime
            .install_declared_rules(&loaded.rules)
            .map_err(|err| format!("failed to install declarative pack hooks/scripts: {err}"))?;
        let theme_palette =
            build_theme_palette(loaded.presentation.theme.as_ref()).map_err(|errs| {
                errs.into_iter()
                    .map(|e| e.to_string())
                    .collect::<Vec<_>>()
                    .join("\n")
            })?;
        let (shader_overrides, shader_warnings) =
            build_shader_overrides(&loaded.content, &loaded.pack_paths);
        for msg in shader_warnings {
            warn!("{msg}");
            mod_runtime.push_warning(msg);
        }
        let rules: Arc<dyn MatchRules> = Arc::new(
            PackMatchRules::new(Arc::new(loaded.rules)).with_shared_runtime(
                mod_runtime.shared_cpu_playcall(),
                mod_runtime.shared_rule_diagnostics(),
            ),
        );
        let (stack_fingerprint, stack_fingerprint_error) = match loaded.stack_fingerprint {
            Ok(fp) => (Some(fp), None),
            Err(err) => {
                warn!("pack stack fingerprint unavailable: {err}");
                (None, Some(err))
            }
        };
        Ok(Self::with_pack_metadata(
            loaded.league,
            rules,
            Some(loaded.content),
            Some(loaded.save_plan),
            saves_root,
            stack_fingerprint,
            stack_fingerprint_error,
            mod_runtime,
            theme_palette,
            shader_overrides,
            loaded.presentation.audio_cues,
            condition,
            settings_store,
            max_frames,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn with_pack_metadata(
        league: LeagueData,
        rules: Arc<dyn MatchRules>,
        content: Option<Content>,
        save_plan: Option<SavePlan>,
        saves_root: PathBuf,
        stack_fingerprint: Option<StackFingerprint>,
        stack_fingerprint_error: Option<String>,
        mod_runtime: AudibleModRuntime,
        theme_palette: ThemePalette,
        shader_overrides: ShaderOverrides,
        audio_cues: AudioCueTable,
        condition: StartupCondition,
        settings_store: Store<AudibleSettings>,
        max_frames: Option<NonZeroU64>,
    ) -> Self {
        let session = GameSession::with_rules(league, condition, rules);
        let mut framebuffer = FrameBuffer::new();
        session.render(&mut framebuffer);
        // Drain any initial boot-only state cleanly without losing startup cues.
        let _ = session.frame();
        Self {
            session,
            framebuffer,
            bindings: KeyBindings::default(),
            content,
            save_plan,
            saves_root,
            stack_fingerprint,
            stack_fingerprint_error,
            mod_runtime,
            theme_palette,
            shader_overrides,
            audio_cues,
            settings_store,
            frame_dirty: true,
            show_help: false,
            show_options: false,
            options_row: 0,
            fixed_steps: 0,
            presented_frames: 0,
            max_frames,
            exit_sent: false,
        }
    }

    /// Returns the live [`AudibleModRuntime`].
    #[must_use]
    pub const fn mod_runtime(&self) -> &AudibleModRuntime {
        &self.mod_runtime
    }

    /// Returns mutable access to the live [`AudibleModRuntime`].
    pub fn mod_runtime_mut(&mut self) -> &mut AudibleModRuntime {
        &mut self.mod_runtime
    }

    /// Advances the host's [`GameSession`] by one 60 Hz frame for `pad` and
    /// ticks [`AudibleModRuntime`] (dispatching hooks, scripts, and commands).
    pub fn step_and_tick(&mut self, pad: audible_core::Pad) {
        self.session.step(pad);
        self.mod_runtime.on_tick(&mut self.session);
        self.fixed_steps = self.fixed_steps.wrapping_add(1);
        self.frame_dirty = true;
    }

    /// Persists dirty [`kit_state::ModStateFile`] into the active [`SavePlan`]
    /// profile directory under [`Self::saves_root`].
    ///
    /// # Errors
    ///
    /// Returns a diagnostic if persistence is locked fail-closed after a failed
    /// load or if atomic persistence fails.
    pub fn flush_mod_state(&mut self) -> Result<(), String> {
        let Some(ref plan) = self.save_plan else {
            return Ok(());
        };
        if !self.mod_runtime.is_mod_state_dirty() && !self.mod_runtime.is_mod_state_locked() {
            return Ok(());
        }
        self.mod_runtime.save_mod_state(&self.saves_root, plan)
    }

    /// Returns the live [`ThemePalette`] enforcing [`UiTrustZone`] isolation.
    #[must_use]
    pub const fn theme_palette(&self) -> &ThemePalette {
        &self.theme_palette
    }

    /// Returns the validated [`ShaderOverrides`] registry (with fail-closed
    /// built-in fallbacks and diagnostics).
    #[must_use]
    pub const fn shader_overrides(&self) -> &ShaderOverrides {
        &self.shader_overrides
    }

    /// Returns the composed logical [`AudioCueTable`].
    #[must_use]
    pub const fn audio_cues(&self) -> &AudioCueTable {
        &self.audio_cues
    }

    /// Resolves logical audio cue `cue_id` against the mounted pack stack.
    #[must_use]
    pub fn resolve_audio_cue(&self, cue_id: &str) -> Option<ResolvedAudioCue> {
        let content = self.content.as_ref()?;
        resolve_audio_cue(&self.audio_cues, cue_id, content)
    }

    /// Returns the live [`GameSession`].
    #[must_use]
    pub const fn session(&self) -> &GameSession {
        &self.session
    }

    /// Returns the mounted pack [`Content`] if loaded from disk.
    #[must_use]
    pub fn content(&self) -> Option<&Content> {
        self.content.as_ref()
    }

    /// Returns the active save isolation [`SavePlan`] if loaded from packs.
    #[must_use]
    pub fn save_plan(&self) -> Option<&SavePlan> {
        self.save_plan.as_ref()
    }

    /// Returns the deterministic [`StackFingerprint`] if loaded from packs and
    /// all pack assets were readable.
    #[must_use]
    pub fn stack_fingerprint(&self) -> Option<&StackFingerprint> {
        self.stack_fingerprint.as_ref()
    }

    /// Returns the explicit error if pack fingerprinting failed on launch.
    #[must_use]
    pub fn stack_fingerprint_error(&self) -> Option<&str> {
        self.stack_fingerprint_error.as_deref()
    }

    /// Returns the active persisted [`Settings<AudibleSettings>`].
    #[must_use]
    pub fn settings(&self) -> &Settings<AudibleSettings> {
        self.settings_store.settings()
    }

    /// Drains queued [`AudioEvent`]s emitted by the 60 Hz simulation.
    pub fn drain_audio_events(&mut self) -> Vec<AudioEvent> {
        self.session.drain_audio_events()
    }

    /// Returns the latest rendered `256 x 240` packed RGB24 pixels.
    #[must_use]
    pub fn rgb24(&self) -> &[u8] {
        self.framebuffer.as_rgb24()
    }

    /// Flushes dirty settings to disk via `kit-settings` and persists any
    /// dirty mod state sidecar to the isolated save profile.
    pub fn flush_settings(&mut self) {
        let _ = self.settings_store.save_if_dirty();
        if let Err(err) = self.flush_mod_state() {
            warn!("failed to persist mod state: {err}");
        }
    }
}

/// Handle to the `256 x 240` NES PPU upload texture presented in Bevy.
#[derive(Resource, Debug, Clone)]
pub struct NesDisplaySurface {
    /// Nearest-filtered `Rgba8UnormSrgb` image asset.
    pub image: Handle<Image>,
}

/// Active Bevy [`Shader`] asset handles populated from validated
/// [`ShaderOverrides`] slots (`post.broadcast`, `field.overlay`).
#[derive(Resource, Debug, Clone, Default)]
pub struct ActivePresentationShaders {
    /// Registered `Shader` handles keyed by slot identifier.
    pub handles: BTreeMap<String, Handle<Shader>>,
}

#[derive(Component)]
struct NesCamera;

#[derive(Component)]
struct ShellOverlayCamera;

#[derive(Component)]
struct OverlayBackdrop;

#[derive(Component)]
struct OverlayText;

/// Launches the interactive windowed Bevy 0.20.1 Audible game with live Ricoh
/// RP2A03 hardware audio, 1:1 integer-scaled `256 x 240` NES presentation, and
/// `F1`/`F2` desktop shell overlays.
///
/// # Errors
///
/// Returns an error string if the requested content pack fails to mount or if
/// display texture allocation fails.
pub fn run_windowed(config: WindowLaunchConfig) -> Result<(), String> {
    let (loaded, settings_store) = if config.packs.is_empty() {
        let mut catalog = discover_default_catalog();
        let scan = MigrationScan::from_catalog(&catalog);
        let settings_store = Store::<AudibleSettings>::open(&config.settings_path, &scan);
        if let Some(err) = invalid_installed_root_error(&catalog) {
            return Err(err);
        }
        let loaded = if catalog.found().is_empty() {
            None
        } else {
            let mods = &settings_store.settings().mods;
            let reserved = audible_reserved_roots();
            let plan = catalog.plan(&reserved, mods.root.as_ref(), &mods.entries);
            Some(load_catalog_plan(&mut catalog, &plan)?)
        };
        (loaded, settings_store)
    } else {
        let mut catalog = open_explicit_pack_catalog(&config.packs)?;
        let scan = MigrationScan::from_catalog(&catalog);
        let settings_store = Store::<AudibleSettings>::open(&config.settings_path, &scan);
        let reserved = audible_reserved_roots();
        let plan = catalog.plan_in_order(&reserved);
        let loaded = load_catalog_plan(&mut catalog, &plan)?;
        (Some(loaded), settings_store)
    };

    let title_suffix = loaded.as_ref().map_or_else(
        || "Minimal League".to_owned(),
        |l| l.league.pack_name.clone(),
    );
    let gfx = settings_store.settings().game.graphics.clone();
    let scale = config.scale_override.unwrap_or(gfx.window_scale);
    let (win_w, win_h) = nes_window_pixel_size(scale);
    let mut window_spec = WindowSpec::new(
        format!("Audible — {title_suffix} (NES 256x240 / RP2A03)"),
        (win_w, win_h),
    );
    window_spec.fullscreen = gfx.fullscreen;
    window_spec.vsync = gfx.vsync;

    let mut app = App::new();
    let mut plugins = DefaultPlugins.set(WindowPlugin {
        primary_window: Some(window_spec.to_bevy_window()),
        ..default()
    });
    if config.mute_device || config.max_frames.is_some() {
        plugins = plugins.disable::<bevy::audio::AudioPlugin>();
    }
    app.add_plugins(plugins);

    let host_state = match loaded {
        Some(loaded) => GameHostState::from_loaded_with_saves_root(
            loaded,
            config.saves_root,
            config.condition,
            settings_store,
            config.max_frames,
        )?,
        None => GameHostState::new(
            LeagueData::minimal_default(),
            config.condition,
            settings_store,
            config.max_frames,
        ),
    };
    install_game_client(&mut app, host_state);
    app.run();
    Ok(())
}

/// Installs all Bevy resources, 60 Hz simulation systems, `256 x 240` display
/// presentation, `kit-bevy-shell` overlays, and live RP2A03 audio into `app`.
pub fn install_game_client(app: &mut App, state: GameHostState) {
    let palette = state.theme_palette.clone();
    let shaders = state.shader_overrides.clone();
    let viewport_bg = palette.color(UiTrustZone::Moddable, "viewport.bg", Color::BLACK);
    app.insert_resource(ClearColor(viewport_bg))
        .insert_resource(Time::<Fixed>::from_hz(DEFAULT_FIXED_HZ))
        .insert_resource(palette)
        .insert_resource(shaders)
        .insert_resource(state)
        .add_systems(
            Startup,
            (
                setup_nes_display,
                setup_shell_overlay,
                setup_presentation_shaders,
            ),
        )
        .add_systems(FixedUpdate, step_game_session)
        .add_systems(
            Update,
            (
                handle_shell_shortcuts,
                sync_nes_surface,
                sync_nes_viewport,
                sync_shell_overlay,
                window_lifecycle,
            )
                .chain(),
        )
        .add_systems(
            Last,
            flush_on_app_exit
                .in_set(bevy::app::OnAppExitSystems)
                .after(bevy::window::ExitSystems),
        );
    if app.is_plugin_added::<bevy::audio::AudioPlugin>() {
        app.add_plugins(audio::plugin);
    }
}

fn setup_nes_display(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut host: ResMut<GameHostState>,
) {
    let w = NonZeroU32::new(NES_WIDTH as u32).expect("NES_WIDTH non-zero");
    let h = NonZeroU32::new(NES_HEIGHT as u32).expect("NES_HEIGHT non-zero");
    let surface = Rgb24Surface::create(&mut images, w, h).expect("create NES RGB surface");
    let _ = surface.upload(&mut images, host.rgb24());
    let handle = surface.image().clone();
    host.frame_dirty = false;

    let entities = spawn_pixel_display(
        &mut commands,
        handle.clone(),
        PixelDisplaySpec::new(w, h),
        None,
    );
    commands.entity(entities.camera).insert(NesCamera);
    commands.insert_resource(surface);
    commands.insert_resource(NesDisplaySurface { image: handle });
}

fn setup_presentation_shaders(
    mut commands: Commands,
    overrides: Res<ShaderOverrides>,
    shaders: Option<ResMut<Assets<Shader>>>,
) {
    let mut active = ActivePresentationShaders::default();
    if let Some(mut shader_assets) = shaders {
        for slot_id in [SHADER_SLOT_POST_BROADCAST, SHADER_SLOT_FIELD_OVERLAY] {
            if let Some(resolved) = overrides.resolve(slot_id) {
                let handle = shader_assets.add(Shader::from_wgsl(
                    resolved.wgsl.to_owned(),
                    format!("audible://shaders/{slot_id}.wgsl"),
                ));
                active.handles.insert(slot_id.to_owned(), handle);
            }
        }
    }
    commands.insert_resource(active);
}

fn setup_shell_overlay(
    mut commands: Commands,
    mut fonts: ResMut<Assets<Font>>,
    palette: Res<ThemePalette>,
) {
    let pixel_font = PixelFont::load(&mut fonts, &PIXEL_FONT_META);
    let text_font = pixel_font.text_font(16.0);
    commands.insert_resource(pixel_font);

    let bg = palette.color(
        UiTrustZone::TrustedOverlay,
        "panel.bg",
        Color::srgba(0.04, 0.06, 0.14, 0.92),
    );
    let border = palette.color(
        UiTrustZone::TrustedOverlay,
        "panel.border",
        Color::srgb(0.95, 0.85, 0.30),
    );
    let text_color = palette.color(UiTrustZone::TrustedOverlay, "text.primary", Color::WHITE);
    let padding = palette.spacing(UiTrustZone::TrustedOverlay, "panel.padding", 14.0);
    let border_w = palette.border(UiTrustZone::TrustedOverlay, "panel.border_width", 2.0);

    let overlay_cam = commands
        .spawn((
            ShellOverlayCamera,
            Camera2d,
            Camera {
                order: 10,
                clear_color: ClearColorConfig::None,
                ..default()
            },
            RenderLayers::none(),
            Msaa::Off,
            Tonemapping::None,
            DebandDither::Disabled,
        ))
        .id();

    commands
        .spawn((
            OverlayBackdrop,
            UiTargetCamera(overlay_cam),
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(24.0),
                top: Val::Px(24.0),
                padding: UiRect::all(Val::Px(padding)),
                border: UiRect::all(Val::Px(border_w)),
                ..default()
            },
            BackgroundColor(bg),
            BorderColor::all(border),
            Visibility::Hidden,
        ))
        .with_children(|parent| {
            parent.spawn((OverlayText, Text::new(""), text_font, TextColor(text_color)));
        });
}

/// Advances [`GameHostState`]'s [`GameSession`] by one 60 Hz frame from Bevy keyboard state.
pub fn step_game_session(keys: Res<ButtonInput<KeyCode>>, mut host: ResMut<GameHostState>) {
    if host.show_options {
        return;
    }
    let pad = host.bindings.sample_pad(&keys);
    let host_ref = &mut *host;
    host_ref.session.step(pad);
    host_ref.mod_runtime.on_tick(&mut host_ref.session);
    for warning in host_ref.mod_runtime.drain_warnings() {
        warn!("mod runtime: {warning}");
    }
    host_ref.fixed_steps = host_ref.fixed_steps.wrapping_add(1);
    host_ref.frame_dirty = true;
}

fn handle_shell_shortcuts(
    keys: Res<ButtonInput<KeyCode>>,
    mut host: ResMut<GameHostState>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
) {
    if keys.just_pressed(KeyCode::F1) {
        host.show_help = !host.show_help;
        if host.show_help {
            host.show_options = false;
        }
    }
    if keys.just_pressed(KeyCode::F2) {
        host.show_options = !host.show_options;
        if host.show_options {
            host.show_help = false;
        } else {
            host.flush_settings();
        }
    }
    if keys.just_pressed(KeyCode::F4) {
        host.settings_store.edit(|s| {
            s.game.audio.output_filter = s.game.audio.output_filter.next();
        });
        host.flush_settings();
    }
    if keys.just_pressed(KeyCode::F11)
        && let Ok(mut win) = windows.single_mut()
    {
        let next_full = !matches!(win.mode, WindowMode::BorderlessFullscreen(_));
        win.mode = if next_full {
            WindowMode::BorderlessFullscreen(MonitorSelection::Current)
        } else {
            WindowMode::Windowed
        };
        host.settings_store.edit(|s| {
            s.game.graphics.fullscreen = next_full;
        });
    }

    if !host.show_options {
        return;
    }

    const OPTION_ROWS: usize = 7;
    if keys.just_pressed(KeyCode::Escape) {
        host.show_options = false;
        host.flush_settings();
        return;
    }
    if keys.just_pressed(KeyCode::ArrowUp) {
        host.options_row = (host.options_row + OPTION_ROWS - 1) % OPTION_ROWS;
    } else if keys.just_pressed(KeyCode::ArrowDown) {
        host.options_row = (host.options_row + 1) % OPTION_ROWS;
    } else if keys.just_pressed(KeyCode::ArrowLeft)
        || keys.just_pressed(KeyCode::ArrowRight)
        || keys.just_pressed(KeyCode::Enter)
        || keys.just_pressed(KeyCode::KeyX)
    {
        let dec = keys.just_pressed(KeyCode::ArrowLeft);
        let row = host.options_row;
        host.settings_store.edit(|s| match row {
            0 => s.game.graphics.aspect_mode = s.game.graphics.aspect_mode.next(),
            1 => s.game.graphics.scaling = s.game.graphics.scaling.next(),
            2 => s.game.audio.source = s.game.audio.source.next(),
            3 => s.game.audio.output_filter = s.game.audio.output_filter.next(),
            4 => {
                s.game.audio.master_volume = adjust_pct(s.game.audio.master_volume, dec);
            }
            5 => {
                s.game.audio.music_volume = adjust_pct(s.game.audio.music_volume, dec);
            }
            6 => {
                s.game.audio.sfx_volume = adjust_pct(s.game.audio.sfx_volume, dec);
            }
            _ => {}
        });
    }
}

const fn adjust_pct(val: u8, dec: bool) -> u8 {
    if dec {
        val.saturating_sub(10)
    } else {
        let next = val.saturating_add(10);
        if next > 100 { 100 } else { next }
    }
}

fn sync_nes_surface(
    mut host: ResMut<GameHostState>,
    surface: Option<Res<Rgb24Surface>>,
    mut images: ResMut<Assets<Image>>,
) {
    if !host.frame_dirty {
        return;
    }
    let Some(surface) = surface else {
        return;
    };
    let host_ref = &mut *host;
    host_ref.session.render(&mut host_ref.framebuffer);
    let _ = surface.upload(&mut images, host_ref.framebuffer.as_rgb24());
    host_ref.frame_dirty = false;
}

fn sync_nes_viewport(
    host: Res<GameHostState>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut cameras: Query<&mut Camera, With<NesCamera>>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    let Ok(mut camera) = cameras.single_mut() else {
        return;
    };
    let gfx = &host.settings().game.graphics;
    let next = compute_nes_viewport(
        window.resolution.physical_size(),
        gfx.aspect_mode,
        gfx.scaling,
    );
    let same = match (camera.viewport.as_ref(), next.as_ref()) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.physical_position == b.physical_position && a.physical_size == b.physical_size
        }
        _ => false,
    };
    if !same {
        camera.viewport = next;
    }
}

fn sync_shell_overlay(
    host: Res<GameHostState>,
    mut backdrop: Query<&mut Visibility, With<OverlayBackdrop>>,
    mut texts: Query<&mut Text, With<OverlayText>>,
) {
    let Ok(mut vis) = backdrop.single_mut() else {
        return;
    };
    let Ok(mut text) = texts.single_mut() else {
        return;
    };

    if host.show_help {
        *vis = Visibility::Visible;
        text.0 = [
            "AUDIBLE CONTROLS (F1 TO CLOSE)",
            "",
            "ARROWS     : D-PAD (MENU / RUN / PLAY)",
            "X          : A BUTTON (SELECT / HIKE / PASS / BURST)",
            "Z          : B BUTTON (BACK / TARGET / DIVE / SWITCH)",
            "ENTER      : START (CONFIRM / PAUSE)",
            "R-SHIFT    : SELECT (SIM WEEK IN SEASON)",
            "",
            "F2         : VIDEO & RP2A03 AUDIO OPTIONS",
            "F4         : CYCLE RP2A03 ANALOG FILTER",
            "F11        : FULLSCREEN    CTRL+Q: QUIT",
        ]
        .join("\n");
    } else if host.show_options {
        *vis = Visibility::Visible;
        let s = &host.settings().game;
        let rows = [
            format!("ASPECT RATIO : {}", s.graphics.aspect_mode.label()),
            format!("SCALING      : {}", s.graphics.scaling.label()),
            format!("AUDIO SOURCE : {}", s.audio.source.label()),
            format!("RP2A03 FILTER: {}", s.audio.output_filter.label()),
            format!("MASTER VOL   : {}%", s.audio.master_volume),
            format!("MUSIC VOL    : {}%", s.audio.music_volume),
            format!("SFX VOL      : {}%", s.audio.sfx_volume),
        ];
        let mut lines = vec![
            "AUDIBLE OPTIONS (F2/ESC TO SAVE & CLOSE)".to_owned(),
            String::new(),
        ];
        for (i, line) in rows.into_iter().enumerate() {
            let marker = if i == host.options_row { "> " } else { "  " };
            lines.push(format!("{marker}{line}"));
        }
        lines.push(String::new());
        lines.push("UP/DOWN: ROW   LEFT/RIGHT: CHANGE".to_owned());
        text.0 = lines.join("\n");
    } else {
        *vis = Visibility::Hidden;
    }
}

fn window_lifecycle(
    keys: Res<ButtonInput<KeyCode>>,
    mut host: ResMut<GameHostState>,
    mut app_exit: MessageWriter<AppExit>,
) {
    if host.exit_sent {
        return;
    }
    host.presented_frames = host.presented_frames.saturating_add(1);
    let quit_shortcut = quit_shortcut_pressed(&keys);
    let hit_cap = host
        .max_frames
        .is_some_and(|cap| host.presented_frames >= cap.get());
    if quit_shortcut || hit_cap {
        host.flush_settings();
        host.exit_sent = true;
        app_exit.write(AppExit::Success);
    }
}

fn flush_on_app_exit(mut exits: MessageReader<AppExit>, mut host: ResMut<GameHostState>) {
    if exits.read().next().is_some() {
        host.flush_settings();
        host.exit_sent = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_viewport_is_exact_1_to_1_integer_multiple_of_256x240() {
        let vp = compute_nes_viewport(
            UVec2::new(768, 720),
            AspectMode::SquarePixels,
            ScalingFilter::Integer,
        )
        .expect("viewport");
        assert_eq!(vp.physical_position, UVec2::new(0, 0));
        assert_eq!(vp.physical_size, UVec2::new(768, 720));

        // 1280x720 centers 768x720 cleanly with pure black pillarboxes.
        let hd = compute_nes_viewport(
            UVec2::new(1280, 720),
            AspectMode::SquarePixels,
            ScalingFilter::Integer,
        )
        .expect("viewport");
        assert_eq!(hd.physical_size, UVec2::new(768, 720));
        assert_eq!(hd.physical_position, UVec2::new(256, 0));
    }

    #[test]
    fn ntsc_crt_preset_applies_8_7_pixel_aspect_ratio() {
        let crt = compute_nes_viewport(
            UVec2::new(1280, 720),
            AspectMode::NtscCrt,
            ScalingFilter::Integer,
        )
        .expect("viewport");
        assert_eq!(crt.physical_size.y, 720);
        // 256 * (8/7) * 3 = 877.71 -> 878
        assert_eq!(crt.physical_size.x, 878);
    }
}
