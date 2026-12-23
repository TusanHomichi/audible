//! Bevy 0.20.1 input and offscreen readback diagnostics for Audible's startup
//! clock on `kit-bevy-host`.
//!
//! Drives [`audible_core::StartMachine`] in `FixedUpdate` from ordinary Bevy
//! `ButtonInput<KeyCode>` keyboard state fed through [`kit_bevy_host`], projects
//! observed clock, pad, and cursor state through [`audible_verify::Observation`],
//! and presents an original synthetic `24 x 16` RGB24 telemetry probe via
//! [`kit_bevy_host::DisplayOutputTarget`].

use std::error::Error;
use std::fmt;
use std::time::Duration;

use audible_core::{
    Pad, SaveClassifier, SaveError, StartError, StartMachine, StartStage, StartStep,
    StartupCondition,
};
use audible_verify::{Candidate, Mismatch, Observation};
use bevy::camera::{ClearColorConfig, ScalingMode};
use bevy::input::InputPlugin;
use bevy::prelude::*;
use bevy::render::view::{DebandDither, Msaa, Tonemapping};
use bevy::sprite::SpriteAlphaMode;
use bevy::time::{TimePlugin, TimeUpdateStrategy};
use kit_bevy_host::{
    AdapterReceipt, DEFAULT_FIXED_HZ, DisplayOutputTarget, HeadlessConfig, HostError,
    KeyboardEdgeFeeder, OffscreenDriver, configure_headless_app, create_rgb_upload_image,
    gpu_image_ready, upload_rgb24_to_rgba8_image,
};
use kit_oracle::backend::{EmulatorBackend, Identity};

pub mod audio;
pub mod game_host;
pub mod league_load;
pub mod probe;
pub mod scenario;
pub mod smoke;

use probe::{
    PROBE_HEIGHT, PROBE_WIDTH, ProbeTelemetry, probe_size, render_probe, verify_probe_observation,
    verify_rgb24_exact,
};

/// Typed error returned by `audible-client` input and readback diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientError {
    /// Underlying `kit-bevy-host` configuration, adapter, render, or readback error.
    Host(HostError),
    /// Deterministic `audible_core::StartMachine` boundary or input error.
    Start(StartError),
    /// Save-RAM classification length error from `audible_core::SaveClassifier`.
    Save(SaveError),
    /// Conflicting keyboard binding configuration.
    InvalidKeyBinding(String),
    /// Synthetic RGB24 probe failed length, uniformity, tag, or sentinel decoding.
    ProbeDecode(String),
    /// Exact RGB24 probe comparison found a differing pixel.
    ProbeMismatch {
        /// Horizontal pixel coordinate (`0..PROBE_WIDTH`).
        x: usize,
        /// Vertical pixel coordinate (`0..PROBE_HEIGHT`).
        y: usize,
        /// Expected RGB24 triple.
        expected: [u8; 3],
        /// Actual RGB24 triple.
        actual: [u8; 3],
    },
    /// Decoded probe [`Observation`] disagreed with the expected host observation.
    ObservationMismatch(Mismatch),
    /// Requested diagnostic menu choice was outside `0..CHOICE_COUNT`.
    InvalidChoice {
        /// Requested menu choice index.
        choice: u8,
        /// Number of valid choices (`4`).
        count: u8,
    },
    /// `FixedUpdate` did not produce a [`StartStep`] or [`StartError`].
    MissingStep,
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Host(err) => write!(f, "host error: {err}"),
            Self::Start(err) => write!(f, "startup clock error: {err}"),
            Self::Save(err) => write!(f, "save classification error: {err}"),
            Self::InvalidKeyBinding(msg) => write!(f, "invalid key binding: {msg}"),
            Self::ProbeDecode(msg) => write!(f, "invalid probe image: {msg}"),
            Self::ProbeMismatch {
                x,
                y,
                expected,
                actual,
            } => write!(
                f,
                "probe RGB24 mismatch at ({x}, {y}): expected {expected:?}, got {actual:?}"
            ),
            Self::ObservationMismatch(mismatch) => {
                write!(f, "probe observation mismatch: {mismatch}")
            }
            Self::InvalidChoice { choice, count } => {
                write!(f, "invalid menu choice {choice}: expected 0..{count}")
            }
            Self::MissingStep => {
                f.write_str("fixed step completed without recording a StartStep or StartError")
            }
        }
    }
}

impl Error for ClientError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Host(err) => Some(err),
            Self::Start(err) => Some(err),
            Self::Save(err) => Some(err),
            Self::InvalidKeyBinding(_)
            | Self::ProbeDecode(_)
            | Self::ProbeMismatch { .. }
            | Self::ObservationMismatch(_)
            | Self::InvalidChoice { .. }
            | Self::MissingStep => None,
        }
    }
}

impl From<HostError> for ClientError {
    fn from(err: HostError) -> Self {
        Self::Host(err)
    }
}

impl From<StartError> for ClientError {
    fn from(err: StartError) -> Self {
        Self::Start(err)
    }
}

impl From<SaveError> for ClientError {
    fn from(err: SaveError) -> Self {
        Self::Save(err)
    }
}

/// Ordinary keyboard bindings for the eight Player 1 [`Pad`] buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyBindings {
    /// Key bound to [`Pad::A`].
    pub a: KeyCode,
    /// Key bound to [`Pad::B`].
    pub b: KeyCode,
    /// Key bound to [`Pad::SELECT`].
    pub select: KeyCode,
    /// Key bound to [`Pad::START`].
    pub start: KeyCode,
    /// Key bound to [`Pad::UP`].
    pub up: KeyCode,
    /// Key bound to [`Pad::DOWN`].
    pub down: KeyCode,
    /// Key bound to [`Pad::LEFT`].
    pub left: KeyCode,
    /// Key bound to [`Pad::RIGHT`].
    pub right: KeyCode,
}

impl Default for KeyBindings {
    fn default() -> Self {
        Self {
            a: KeyCode::KeyX,
            b: KeyCode::KeyZ,
            select: KeyCode::ShiftRight,
            start: KeyCode::Enter,
            up: KeyCode::ArrowUp,
            down: KeyCode::ArrowDown,
            left: KeyCode::ArrowLeft,
            right: KeyCode::ArrowRight,
        }
    }
}

impl KeyBindings {
    const fn entries(self) -> [(&'static str, Pad, KeyCode); 8] {
        [
            ("A", Pad::A, self.a),
            ("B", Pad::B, self.b),
            ("Select", Pad::SELECT, self.select),
            ("Start", Pad::START, self.start),
            ("Up", Pad::UP, self.up),
            ("Down", Pad::DOWN, self.down),
            ("Left", Pad::LEFT, self.left),
            ("Right", Pad::RIGHT, self.right),
        ]
    }

    /// Rejects duplicate `KeyCode` assignments across distinct buttons.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::InvalidKeyBinding`] if two buttons share a key.
    pub fn validate(&self) -> Result<(), ClientError> {
        let entries = self.entries();
        for (i, &(lhs_name, _, lhs_key)) in entries.iter().enumerate() {
            for &(rhs_name, _, rhs_key) in &entries[i + 1..] {
                if lhs_key == rhs_key {
                    return Err(ClientError::InvalidKeyBinding(format!(
                        "{lhs_name} and {rhs_name} are both bound to {lhs_key:?}"
                    )));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn sample_pad(&self, keys: &ButtonInput<KeyCode>) -> Pad {
        let mut pad = Pad::EMPTY;
        for (_, button, key) in self.entries() {
            if keys.pressed(key) {
                pad |= button;
            }
        }
        pad
    }
}

/// Bevy ECS resource owning Audible's [`StartMachine`] and host telemetry.
#[derive(Resource, Debug, Clone)]
pub struct StartupHostState {
    machine: StartMachine,
    bindings: KeyBindings,
    last_step: Option<StartStep>,
    last_error: Option<StartError>,
    last_surface_error: Option<HostError>,
    fixed_steps: u64,
    update_passes: u64,
    uploads: u64,
    probe_dirty: bool,
}

impl StartupHostState {
    fn from_validated(machine: StartMachine, bindings: KeyBindings) -> Self {
        Self {
            machine,
            bindings,
            last_step: None,
            last_error: None,
            last_surface_error: None,
            fixed_steps: 0,
            update_passes: 0,
            uploads: 0,
            probe_dirty: true,
        }
    }

    /// Creates a pre-tick host state for `condition` and validated `bindings`.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::InvalidKeyBinding`] if `bindings` has duplicates.
    pub fn new(condition: StartupCondition, bindings: KeyBindings) -> Result<Self, ClientError> {
        bindings.validate()?;
        Ok(Self::from_validated(StartMachine::new(condition), bindings))
    }

    /// Creates a pre-tick host state by classifying an optional 8,192-byte save.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::InvalidKeyBinding`] on duplicate bindings or
    /// [`ClientError::Save`] if `save` has an invalid length.
    pub fn from_save(
        save: Option<&[u8]>,
        classifier: &SaveClassifier,
        bindings: KeyBindings,
    ) -> Result<Self, ClientError> {
        bindings.validate()?;
        Ok(Self::from_validated(
            StartMachine::from_save(save, classifier)?,
            bindings,
        ))
    }

    /// Returns the wrapped [`StartMachine`].
    #[must_use]
    pub const fn machine(&self) -> &StartMachine {
        &self.machine
    }

    /// Returns the validated [`KeyBindings`].
    #[must_use]
    pub const fn bindings(&self) -> KeyBindings {
        self.bindings
    }

    /// Projects the current state into an [`audible_verify::Observation`].
    #[must_use]
    pub const fn observation(&self) -> Observation {
        Observation::from_machine(&self.machine)
    }

    /// Returns the number of `Update` passes executed since installation.
    #[must_use]
    pub const fn update_passes(&self) -> u64 {
        self.update_passes
    }

    /// Returns the number of probe RGB24 uploads performed in `Update`.
    #[must_use]
    pub const fn uploads(&self) -> u64 {
        self.uploads
    }

    /// Returns whether the probe surface still awaits an `Update` upload.
    #[must_use]
    pub const fn probe_dirty(&self) -> bool {
        self.probe_dirty
    }

    /// Renders the expected synthetic RGB24 probe matching the current state.
    #[must_use]
    pub fn render_probe(&self) -> Vec<u8> {
        render_probe(&self.machine, self.last_step, self.last_error.is_some())
    }

    fn step_result(&self, fixed_before: u64) -> Result<StartStep, ClientError> {
        if self.fixed_steps != fixed_before.wrapping_add(1) {
            return Err(ClientError::MissingStep);
        }
        if let Some(err) = self.last_error {
            return Err(ClientError::Start(err));
        }
        self.last_step.ok_or(ClientError::MissingStep)
    }
}

/// CPU-writable RGBA8 surface handle uploaded to Bevy's sprite pass.
#[derive(Resource, Debug, Clone)]
pub struct ProbeSurface {
    /// Handle to the `Rgba8UnormSrgb` upload texture.
    pub image: Handle<Image>,
}

/// Installs [`StartupHostState`] and the shared `FixedUpdate` / `Update` systems.
pub fn install_startup_clock(app: &mut App, state: StartupHostState) {
    app.insert_resource(state)
        .add_systems(Startup, setup_probe_display)
        .add_systems(FixedUpdate, step_start_machine)
        .add_systems(Update, sync_probe_surface);
}

/// Allocates the `24 x 16` synthetic probe upload image and uploads its initial
/// pre-tick frame into `Assets<Image>`.
///
/// # Errors
///
/// Returns [`ClientError::Host`] if `Assets<Image>` is missing or upload fails.
pub fn install_probe_display(app: &mut App) -> Result<ProbeSurface, ClientError> {
    let (width, height) = probe_size();
    let initial_rgb = app
        .world()
        .get_resource::<StartupHostState>()
        .ok_or(HostError::MissingResource("StartupHostState"))?
        .render_probe();
    let handle = {
        let mut images = app
            .world_mut()
            .get_resource_mut::<Assets<Image>>()
            .ok_or(HostError::MissingResource("Assets<Image>"))?;
        let handle = create_rgb_upload_image(&mut images, width, height)?;
        upload_rgb24_to_rgba8_image(&mut images, &handle, width, height, &initial_rgb)?;
        handle
    };
    app.world_mut()
        .resource_mut::<StartupHostState>()
        .probe_dirty = false;
    let surface = ProbeSurface { image: handle };
    app.insert_resource(surface.clone());
    Ok(surface)
}

fn probe_surface_ready(app: &App) -> Result<bool, String> {
    let state = app
        .world()
        .get_resource::<StartupHostState>()
        .ok_or_else(|| "StartupHostState resource missing".to_owned())?;
    if let Some(err) = &state.last_surface_error {
        return Err(err.to_string());
    }
    if state.probe_dirty {
        return Ok(false);
    }
    let surface = app
        .world()
        .get_resource::<ProbeSurface>()
        .ok_or_else(|| "ProbeSurface resource missing".to_owned())?;
    Ok(gpu_image_ready(app, &surface.image))
}

/// Reads the coupled `(host_frame, polled_ticks, fixed_elapsed)` clock tuple
/// directly from [`StartupHostState`] and Bevy's `Time<Fixed>`.
#[must_use]
pub fn read_startup_clock(world: &World) -> (u64, u64, Duration) {
    let clock = world.resource::<StartupHostState>().machine().clock();
    (
        clock.host_frame(),
        clock.polled_ticks(),
        world.resource::<Time<Fixed>>().elapsed(),
    )
}

fn setup_probe_display(
    mut commands: Commands,
    surface: Option<Res<ProbeSurface>>,
    target: Option<Res<DisplayOutputTarget>>,
) {
    let (Some(surface), Some(target)) = (surface, target) else {
        return;
    };
    let mut sprite = Sprite::from_image(surface.image.clone());
    sprite.alpha_mode = SpriteAlphaMode::Opaque;
    commands.spawn((sprite, Transform::IDENTITY));

    let (width, height) = target.size();
    commands.spawn((
        Camera2d,
        Camera {
            order: 0,
            clear_color: ClearColorConfig::Custom(Color::BLACK),
            ..default()
        },
        Msaa::Off,
        Tonemapping::None,
        DebandDither::Disabled,
        Projection::Orthographic(OrthographicProjection {
            scaling_mode: ScalingMode::Fixed {
                width: width as f32,
                height: height as f32,
            },
            ..OrthographicProjection::default_2d()
        }),
        target.render_target(),
    ));
}

fn step_start_machine(keys: Res<ButtonInput<KeyCode>>, mut state: ResMut<StartupHostState>) {
    let raw_pad = state.bindings.sample_pad(&keys);
    state.fixed_steps = state.fixed_steps.wrapping_add(1);
    match state.machine.step(raw_pad) {
        Ok(step) => {
            state.last_step = Some(step);
            state.last_error = None;
            state.probe_dirty = true;
        }
        Err(err) => {
            state.last_error = Some(err);
            state.probe_dirty = true;
        }
    }
}

fn sync_probe_surface(
    mut state: ResMut<StartupHostState>,
    surface: Option<Res<ProbeSurface>>,
    images: Option<ResMut<Assets<Image>>>,
) {
    state.update_passes += 1;
    if !state.probe_dirty {
        return;
    }
    let (Some(surface), Some(mut images)) = (surface, images) else {
        return;
    };
    let (width, height) = probe_size();
    let rgb = state.render_probe();
    match upload_rgb24_to_rgba8_image(&mut images, &surface.image, width, height, &rgb) {
        Ok(()) => {
            state.last_surface_error = None;
            state.probe_dirty = false;
            state.uploads += 1;
        }
        Err(err) => {
            state.last_surface_error = Some(err);
        }
    }
}

/// Common keyboard-stepping and telemetry-probe verification interface shared
/// by [`InertStartupHost`] and [`StartupOffscreenHost`].
pub trait StartupDriver {
    /// Returns the current [`StartupHostState`] resource.
    fn state(&self) -> &StartupHostState;

    /// Feeds ordinary held keyboard `KeyCode`s into `FixedUpdate` and [`StartMachine`].
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] on host or [`StartMachine`] failure.
    fn step_keys(&mut self, held: &[KeyCode]) -> Result<StartStep, ClientError>;

    /// Verifies the current `24 x 16` RGB24 probe (decoding and checking
    /// [`Observation::first_mismatch`] in inert mode, plus bit-exact GPU
    /// readback comparison in offscreen mode).
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] on capture, pixel mismatch, decode, or
    /// observation mismatch failure.
    fn verify_probe(&mut self) -> Result<(Vec<u8>, ProbeTelemetry), ClientError>;
}

/// GPU-free Bevy 0.20.1 host driving [`StartMachine`] through
/// [`KeyboardEdgeFeeder`], `InputPlugin`, and `TimePlugin`.
pub struct InertStartupHost {
    app: App,
    feeder: KeyboardEdgeFeeder,
}

impl InertStartupHost {
    /// Creates a GPU-free host from a validated [`StartupHostState`].
    #[must_use]
    pub fn new(state: StartupHostState) -> Self {
        let mut app = App::new();
        app.add_plugins((TimePlugin, InputPlugin))
            .insert_resource(Time::<Fixed>::from_hz(DEFAULT_FIXED_HZ))
            .insert_resource(TimeUpdateStrategy::FixedTimesteps(0));
        install_startup_clock(&mut app, state);
        Self {
            app,
            feeder: KeyboardEdgeFeeder::new(),
        }
    }

    /// Returns the underlying Bevy [`App`].
    #[must_use]
    pub const fn app(&self) -> &App {
        &self.app
    }

    /// Returns mutable access to the underlying Bevy [`App`].
    pub fn app_mut(&mut self) -> &mut App {
        &mut self.app
    }

    /// Wraps this host in an [`InertStartupCandidate`] driven by an independent
    /// `pad_to_keys` mapping closure for [`audible_verify::verify_candidate`].
    #[must_use]
    pub fn into_candidate<F>(self, pad_to_keys: F) -> InertStartupCandidate<F>
    where
        F: FnMut(Pad, &mut Vec<KeyCode>),
    {
        InertStartupCandidate::new(self, pad_to_keys)
    }
}

/// Adapts [`InertStartupHost`] to [`audible_verify::Candidate`] so
/// [`audible_verify::verify_candidate`] exercises the Bevy `FixedUpdate` host
/// through ordinary [`KeyCode`] press/release edges via a caller-supplied
/// [`Pad`]-to-key mapping.
pub struct InertStartupCandidate<F> {
    host: InertStartupHost,
    pad_to_keys: F,
    held_keys: Vec<KeyCode>,
}

impl<F> InertStartupCandidate<F>
where
    F: FnMut(Pad, &mut Vec<KeyCode>),
{
    /// Wraps `host` with a caller-supplied `pad_to_keys` mapping closure.
    ///
    /// On each boundary, the key buffer is cleared and populated by
    /// `pad_to_keys` before stepping `host` through [`StartupDriver::step_keys`].
    #[must_use]
    pub fn new(host: InertStartupHost, pad_to_keys: F) -> Self {
        Self {
            host,
            pad_to_keys,
            held_keys: Vec::with_capacity(8),
        }
    }
}

impl<F> InertStartupCandidate<F> {
    /// Returns the wrapped [`InertStartupHost`].
    #[must_use]
    pub const fn host(&self) -> &InertStartupHost {
        &self.host
    }

    /// Returns mutable access to the wrapped [`InertStartupHost`].
    pub fn host_mut(&mut self) -> &mut InertStartupHost {
        &mut self.host
    }

    /// Consumes the adapter and returns the wrapped [`InertStartupHost`].
    #[must_use]
    pub fn into_host(self) -> InertStartupHost {
        self.host
    }
}

impl<F> EmulatorBackend for InertStartupCandidate<F>
where
    F: FnMut(Pad, &mut Vec<KeyCode>),
{
    type Input = Pad;
    type Error = ClientError;

    fn identity(&self) -> Identity<'_> {
        Identity {
            producer: "audible-client::InertStartupHost",
            boundary: "fixed host frame",
        }
    }

    fn host_frame(&self) -> u64 {
        self.host.state().machine().clock().host_frame()
    }

    fn advance(&mut self, input: &Self::Input) -> Result<(), Self::Error> {
        self.held_keys.clear();
        (self.pad_to_keys)(*input, &mut self.held_keys);
        self.host.step_keys(&self.held_keys)?;
        Ok(())
    }
}

impl<F> Candidate for InertStartupCandidate<F>
where
    F: FnMut(Pad, &mut Vec<KeyCode>),
{
    fn stage(&self) -> StartStage {
        self.host.state().machine().stage()
    }

    fn observation(&self) -> Observation {
        self.host.state().observation()
    }
}

impl StartupDriver for InertStartupHost {
    fn state(&self) -> &StartupHostState {
        self.app.world().resource::<StartupHostState>()
    }

    fn step_keys(&mut self, held: &[KeyCode]) -> Result<StartStep, ClientError> {
        let fixed_before = self.state().fixed_steps;
        self.feeder.step(&mut self.app, held)?;
        self.state().step_result(fixed_before)
    }

    fn verify_probe(&mut self) -> Result<(Vec<u8>, ProbeTelemetry), ClientError> {
        let state = self.state();
        let rgb = state.render_probe();
        let telemetry = verify_probe_observation(state.observation(), &rgb)?;
        Ok((rgb, telemetry))
    }
}

/// Headless Bevy 0.20.1 offscreen GPU host driving Audible's [`StartMachine`]
/// through [`OffscreenDriver`].
pub struct StartupOffscreenHost {
    app: App,
    driver: OffscreenDriver,
}

impl StartupOffscreenHost {
    /// Creates a software-Vulkan (`HeadlessConfig::software_vulkan`) offscreen
    /// host at `24 x 16` without running an initial `prepare()` pass.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] on headless configuration or adapter failure.
    pub fn software_vulkan(state: StartupHostState) -> Result<Self, ClientError> {
        let (width, height) = probe_size();
        Self::new(state, HeadlessConfig::software_vulkan(width, height))
    }

    /// Creates an offscreen host using an explicit [`HeadlessConfig`].
    ///
    /// # Errors
    ///
    /// Rejects dimensions other than [`PROBE_WIDTH`] x [`PROBE_HEIGHT`],
    /// invalid configs, or adapter mismatches.
    pub fn new(state: StartupHostState, config: HeadlessConfig) -> Result<Self, ClientError> {
        if config.width.get() != PROBE_WIDTH || config.height.get() != PROBE_HEIGHT {
            return Err(HostError::InvalidConfig(format!(
                "probe host requires {PROBE_WIDTH}x{PROBE_HEIGHT}, got {}x{}",
                config.width.get(),
                config.height.get()
            ))
            .into());
        }
        let mut app = App::new();
        configure_headless_app(&mut app, config)?;
        install_startup_clock(&mut app, state);
        install_probe_display(&mut app)?;
        let driver = OffscreenDriver::finish_app(&mut app)?;
        Ok(Self { app, driver })
    }

    /// Returns the verified GPU [`AdapterReceipt`] captured on finish.
    #[must_use]
    pub fn adapter_receipt(&self) -> &AdapterReceipt {
        self.driver.adapter_receipt()
    }

    /// Returns the underlying [`OffscreenDriver`].
    #[must_use]
    pub const fn driver(&self) -> &OffscreenDriver {
        &self.driver
    }

    /// Returns the underlying Bevy [`App`].
    #[must_use]
    pub const fn app(&self) -> &App {
        &self.app
    }

    /// Returns mutable access to the underlying Bevy [`App`].
    pub fn app_mut(&mut self) -> &mut App {
        &mut self.app
    }

    /// Returns disjoint mutable references to the Bevy [`App`] and [`OffscreenDriver`].
    pub fn parts_mut(&mut self) -> (&mut App, &mut OffscreenDriver) {
        (&mut self.app, &mut self.driver)
    }

    /// Settles rendering with zero fixed ticks while checking that neither
    /// [`StartMachine`] nor `Time<Fixed>` advances.
    ///
    /// # Errors
    ///
    /// Propagates any [`HostError`] wrapped in [`ClientError::Host`].
    pub fn prepare(&mut self) -> Result<(), ClientError> {
        self.driver
            .prepare(&mut self.app, probe_surface_ready, read_startup_clock)
            .map_err(ClientError::from)
    }

    /// Settles if needed and reads packed RGB24 pixels from [`DisplayOutputTarget`].
    ///
    /// # Errors
    ///
    /// Propagates any [`HostError`] wrapped in [`ClientError::Host`].
    pub fn read_rgb24(&mut self) -> Result<Vec<u8>, ClientError> {
        self.driver
            .read_rgb24(&mut self.app, probe_surface_ready, read_startup_clock)
            .map_err(ClientError::from)
    }

    /// Forces a fresh zero-fixed-step render pass and reads packed RGB24 pixels.
    ///
    /// # Errors
    ///
    /// Propagates any [`HostError`] wrapped in [`ClientError::Host`].
    pub fn rerender_and_read_rgb24(&mut self) -> Result<Vec<u8>, ClientError> {
        self.driver
            .rerender_and_read_rgb24(&mut self.app, probe_surface_ready, read_startup_clock)
            .map_err(ClientError::from)
    }
}

impl StartupDriver for StartupOffscreenHost {
    fn state(&self) -> &StartupHostState {
        self.app.world().resource::<StartupHostState>()
    }

    fn step_keys(&mut self, held: &[KeyCode]) -> Result<StartStep, ClientError> {
        let fixed_before = self.state().fixed_steps;
        self.driver.step(&mut self.app, held)?;
        self.state().step_result(fixed_before)
    }

    fn verify_probe(&mut self) -> Result<(Vec<u8>, ProbeTelemetry), ClientError> {
        let expected_rgb = self.state().render_probe();
        let expected_obs = self.state().observation();
        let actual_rgb = self.read_rgb24()?;
        verify_rgb24_exact(&expected_rgb, &actual_rgb)?;
        let telemetry = verify_probe_observation(expected_obs, &actual_rgb)?;
        Ok((actual_rgb, telemetry))
    }
}
