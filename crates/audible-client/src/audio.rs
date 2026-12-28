//! Desktop Bevy audio bridge wiring [`audible_audio`] (Ricoh RP2A03 hardware APU,
//! `.nsf`/`.nsfe` playback, and `.ogg`/`.wav` mod overrides) into `bevy::audio`
//! via `kit-bevy-shell::audio`.

use std::collections::HashSet;
use std::num::NonZeroU32;
use std::sync::Arc;

use audible_audio::{
    AUDIO_SAMPLE_RATE, AudioRouter, ChannelGains, LiveRp2a03Handle, LiveSendError, OutputFilter,
    ResolvedMusic, ResolvedSfx, StereoStream, decode_audio_bytes, live_rp2a03_stream, nsf_stream,
    output_filter_from_setting, silent_nes_stream,
};
use audible_core::{AudioEvent, GameScreen, MusicTrack, SfxCue};
use audible_schema::{AudioSettings, AudioSource};
use bevy::audio::{
    AddAudioSource, AudioPlayer, AudioSink, AudioSinkPlayback, Decodable, PlaybackSettings, Volume,
};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use kit_bevy_shell::audio::{KitAudioAssetsPlugin, PcmAudioAsset, SingleUseStreamAsset};
use kit_pack::loader::Content;
use kit_ui::{AudioBus, AudioCueTable};

use crate::game_host::GameHostState;
use crate::presentation::resolve_audio_cue;

/// Streamable Bevy audio asset for authentic `.nsf` / `.nsfe` soundtracks via `rp2a03::NsfPlayer`.
#[derive(Asset, TypePath, Clone, Debug)]
pub struct NsfTrackAsset {
    /// Raw `.nsf` / `.nsfe` image bytes.
    pub bytes: Arc<[u8]>,
    /// Optional 1-based track index.
    pub song: Option<u8>,
    /// Active RP2A03 hardware output filter.
    pub filter: OutputFilter,
}

impl Decodable for NsfTrackAsset {
    type Decoder = StereoStream;

    fn decoder(&self) -> Self::Decoder {
        match nsf_stream(Arc::clone(&self.bytes), self.song, self.filter) {
            Ok(stream) => stream,
            Err(err) => {
                warn!("invalid NSF/NSFE soundtrack: {err}");
                silent_nes_stream()
            }
        }
    }
}

#[derive(Component)]
struct LiveChipEntity;

#[derive(Component)]
struct ExternalMusicEntity;

#[derive(Component)]
struct ExternalSfxEntity;

/// Hard upper bound on concurrently active looping external SFX playback
/// entities so misbehaving or repeatedly triggered looping cues cannot grow
/// unboundedly.
pub const MAX_ACTIVE_LOOPING_SFX: usize = 8;

/// Marker component attached to active looping external SFX playback entities.
///
/// Re-triggering the same [`SfxCue`] despawns its previous entity before
/// spawning the replacement, exceeding [`MAX_ACTIVE_LOOPING_SFX`] evicts the
/// oldest looping cue, and leaving [`GameScreen::Match`] or receiving
/// [`AudioEvent::StopMusic`] despawns all active looping SFX entities.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveLoopingSfx(pub SfxCue);

/// Per-entity cue gain multiplier & bus attached to spawned external audio
/// entities so focus/settings volume updates preserve `volume_pct` (including
/// muted `0%` cues) and route through the cue's declared [`AudioBus`].
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct CuePlaybackGain {
    /// Target mixing bus for gain lookup.
    pub bus: AudioBus,
    /// Cue-specific linear gain multiplier (`volume_pct / 100.0`).
    pub scale: f32,
}

/// Playback metadata derived from a resolved [`kit_ui::ResolvedAudioCue`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CuePlaybackMeta {
    /// Logical mixing bus.
    pub bus: AudioBus,
    /// Linear gain multiplier (`volume_pct / 100.0`).
    pub volume_scale: f32,
    /// Playback speed ratio derived from `pitch_cents` (`2^(cents/1200)`).
    pub pitch_speed: f32,
    /// Whether the cue loops continuously.
    pub looping: bool,
}

impl CuePlaybackMeta {
    /// Default metadata for an unrouted music track.
    #[must_use]
    pub const fn default_music() -> Self {
        Self {
            bus: AudioBus::Music,
            volume_scale: 1.0,
            pitch_speed: 1.0,
            looping: true,
        }
    }

    /// Default metadata for an unrouted one-shot SFX cue.
    #[must_use]
    pub const fn default_sfx() -> Self {
        Self {
            bus: AudioBus::Sfx,
            volume_scale: 1.0,
            pitch_speed: 1.0,
            looping: false,
        }
    }

    fn from_resolved(resolved: &kit_ui::ResolvedAudioCue) -> Self {
        let pitch_speed = 2.0_f32
            .powf(f32::from(resolved.pitch_cents) / 1200.0)
            .clamp(0.25, 4.0);
        Self {
            bus: resolved.bus,
            volume_scale: f32::from(resolved.volume_pct) / 100.0,
            pitch_speed,
            looping: resolved.looping,
        }
    }
}

/// Computes the effective linear sink volume for a spawned audio cue from
/// global [`ChannelGains`], the cue's [`AudioBus`], and its per-cue `scale`.
#[must_use]
pub fn compute_cue_sink_volume(gains: ChannelGains, bus: AudioBus, scale: f32) -> f32 {
    let base = match bus {
        AudioBus::Music | AudioBus::Ambient => gains.music,
        AudioBus::Sfx | AudioBus::Voice | AudioBus::Ui => gains.sfx,
    };
    (base * scale).max(0.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingMusicCommand {
    Play(audible_core::MusicTrack),
    Stop,
}

/// Bounded coalescing retry state for persistent RP2A03 controls.
///
/// Transient one-shot SFX are never buffered when the ring is saturated (for
/// example on a headless/no-device system where Bevy does not pull samples),
/// keeping memory O(1) while guaranteeing the latest filter, gains, and music
/// transition are delivered once the callback drains.
#[derive(Default)]
struct PendingChipControls {
    filter: Option<OutputFilter>,
    gains: Option<(f32, f32)>,
    music: Option<PendingMusicCommand>,
}

impl PendingChipControls {
    fn is_empty(&self) -> bool {
        self.filter.is_none() && self.gains.is_none() && self.music.is_none()
    }

    fn clear(&mut self) {
        self.filter = None;
        self.gains = None;
        self.music = None;
    }
}

/// Runtime Bevy ECS state bridging [`GameHostState`]'s [`AudioEvent`]s to the
/// live RP2A03 chip stream and external `.nsf`/`.ogg`/`.wav` audio entities.
#[derive(Resource, Default)]
pub struct AudioBridgeState {
    chip_handle: Option<LiveRp2a03Handle>,
    pending: PendingChipControls,
    external_music_entity: Option<Entity>,
    looping_sfx_entities: Vec<(SfxCue, Entity)>,
    last_in_match: bool,
    last_settings: Option<AudioSettings>,
    last_muted: bool,
    warned_audio_errors: HashSet<String>,
}

impl AudioBridgeState {
    fn despawn_all_looping_sfx(&mut self, commands: &mut Commands) {
        for (_, ent) in self.looping_sfx_entities.drain(..) {
            commands.entity(ent).despawn();
        }
    }

    fn replace_looping_sfx(&mut self, commands: &mut Commands, cue: SfxCue, entity: Entity) {
        if let Some(pos) = self
            .looping_sfx_entities
            .iter()
            .position(|(c, _)| *c == cue)
        {
            let (_, prev) = self.looping_sfx_entities.remove(pos);
            commands.entity(prev).despawn();
        }
        while self.looping_sfx_entities.len() >= MAX_ACTIVE_LOOPING_SFX {
            let (_, oldest) = self.looping_sfx_entities.remove(0);
            commands.entity(oldest).despawn();
        }
        self.looping_sfx_entities.push((cue, entity));
    }

    fn warn_once(&mut self, warnings: Vec<String>) {
        for msg in warnings {
            if self.warned_audio_errors.insert(msg.clone()) {
                warn!("{msg}");
            }
        }
    }
    fn flush_pending(&mut self) {
        let Some(chip) = &self.chip_handle else {
            self.pending.clear();
            return;
        };
        if let Some(filter) = self.pending.filter {
            match chip.set_output_filter(filter) {
                Ok(()) => self.pending.filter = None,
                Err(LiveSendError::Full(_)) => return,
                Err(LiveSendError::Disconnected(_)) => {
                    self.pending.clear();
                    return;
                }
            }
        }
        if let Some((music, sfx)) = self.pending.gains {
            match chip.set_gains(music, sfx) {
                Ok(()) => self.pending.gains = None,
                Err(LiveSendError::Full(_)) => return,
                Err(LiveSendError::Disconnected(_)) => {
                    self.pending.clear();
                    return;
                }
            }
        }
        if let Some(music_cmd) = self.pending.music {
            let res = match music_cmd {
                PendingMusicCommand::Play(track) => chip.play_music(track),
                PendingMusicCommand::Stop => chip.stop_music(),
            };
            match res {
                Ok(()) => self.pending.music = None,
                Err(LiveSendError::Full(_)) => {}
                Err(LiveSendError::Disconnected(_)) => self.pending.clear(),
            }
        }
    }

    fn set_filter(&mut self, filter: OutputFilter) {
        self.pending.filter = Some(filter);
        self.flush_pending();
    }

    fn set_gains(&mut self, music: f32, sfx: f32) {
        self.pending.gains = Some((music, sfx));
        self.flush_pending();
    }

    fn play_music(&mut self, track: audible_core::MusicTrack) {
        self.pending.music = Some(PendingMusicCommand::Play(track));
        self.flush_pending();
    }

    fn stop_music(&mut self) {
        self.pending.music = Some(PendingMusicCommand::Stop);
        self.flush_pending();
    }

    fn play_sfx(&mut self, cue: audible_core::SfxCue) {
        self.flush_pending();
        if !self.pending.is_empty() {
            return;
        }
        if let Some(chip) = &self.chip_handle {
            // Transient one-shot SFX are discarded on saturation rather than
            // buffered unboundedly.
            let _ = chip.play_sfx(cue);
        }
    }
}

/// Installs the live RP2A03 Bevy audio bridge systems.
pub fn plugin(app: &mut App) {
    app.add_plugins(KitAudioAssetsPlugin)
        .add_audio_source::<NsfTrackAsset>()
        .init_resource::<AudioBridgeState>()
        .add_systems(Startup, spawn_live_rp2a03_chip)
        .add_systems(Update, sync_audio_bridge);
}

fn spawn_live_rp2a03_chip(
    mut commands: Commands,
    mut chip_assets: ResMut<Assets<SingleUseStreamAsset>>,
    mut bridge: ResMut<AudioBridgeState>,
    host: Option<Res<GameHostState>>,
) {
    let rate = NonZeroU32::new(AUDIO_SAMPLE_RATE).expect("non-zero NES audio sample rate");
    let (handle, stream) = live_rp2a03_stream();
    bridge.chip_handle = Some(handle);
    if let Some(host) = host {
        let audio = &host.settings().game.audio;
        let gains = AudioRouter::gains(audio, false);
        bridge.set_filter(output_filter_from_setting(audio.output_filter));
        bridge.set_gains(gains.music, gains.sfx);
    }
    let asset = chip_assets.add(SingleUseStreamAsset::new(stream, rate));
    commands.spawn((
        LiveChipEntity,
        AudioPlayer(asset),
        PlaybackSettings::ONCE.with_volume(Volume::Linear(1.0)),
    ));
}

/// Resolves music playback by consulting the pack's logical [`AudioCueTable`]
/// (`"music.<stem>"`) when [`AudioSource::ModOverride`] is active, then falling
/// back to [`AudioRouter::resolve_music_with_warnings`].
///
/// Under [`AudioSource::AuthenticRp2a03`], external PCM audio cues are bypassed
/// so authentic NES RP2A03 synthesis / `.nsf` playback remains untouched.
///
/// Returns `(resolved_music, cue_meta, warnings)`.
#[must_use]
pub fn resolve_music_with_cues(
    content: Option<&Content>,
    audio_cues: &AudioCueTable,
    track: MusicTrack,
    soundtrack_song: Option<u8>,
    settings: &AudioSettings,
) -> (ResolvedMusic, CuePlaybackMeta, Vec<String>) {
    let mut warnings = Vec::new();
    if settings.source == AudioSource::ModOverride {
        let cue_id = format!("music.{}", track.asset_stem());
        if let Some(c) = content
            && let Some(resolved) = resolve_audio_cue(audio_cues, &cue_id, c)
            && let Some(asset) = c.asset(&resolved.asset_path)
        {
            match asset.read() {
                Ok(bytes) => match decode_audio_bytes(&bytes) {
                    Ok(pcm) => {
                        let meta = CuePlaybackMeta::from_resolved(&resolved);
                        return (
                            ResolvedMusic::External { pcm: Arc::new(pcm) },
                            meta,
                            warnings,
                        );
                    }
                    Err(err) => warnings.push(format!(
                        "audio cue `{cue_id}` (`{}` in pack `{}`) failed to decode: {err}",
                        resolved.asset_path, resolved.pack
                    )),
                },
                Err(err) => warnings.push(format!(
                    "audio cue `{cue_id}` (`{}` in pack `{}`) failed to read: {err}",
                    resolved.asset_path, resolved.pack
                )),
            }
        }
    }
    let (music, router_warnings) =
        AudioRouter::resolve_music_with_warnings(content, track, soundtrack_song, settings);
    warnings.extend(router_warnings);
    (music, CuePlaybackMeta::default_music(), warnings)
}

/// Resolves SFX playback by consulting the pack's logical [`AudioCueTable`]
/// (`"sfx.<stem>"`) when [`AudioSource::ModOverride`] is active, then falling
/// back to [`AudioRouter::resolve_sfx_with_warnings`].
///
/// Under [`AudioSource::AuthenticRp2a03`], external PCM audio cues are bypassed
/// so authentic NES RP2A03 hardware SFX remains untouched.
///
/// Returns `(resolved_sfx, cue_meta, warnings)`.
#[must_use]
pub fn resolve_sfx_with_cues(
    content: Option<&Content>,
    audio_cues: &AudioCueTable,
    cue: SfxCue,
    settings: &AudioSettings,
) -> (ResolvedSfx, CuePlaybackMeta, Vec<String>) {
    let mut warnings = Vec::new();
    if settings.source == AudioSource::ModOverride {
        let cue_id = format!("sfx.{}", cue.asset_stem());
        if let Some(c) = content
            && let Some(resolved) = resolve_audio_cue(audio_cues, &cue_id, c)
            && let Some(asset) = c.asset(&resolved.asset_path)
        {
            match asset.read() {
                Ok(bytes) => match decode_audio_bytes(&bytes) {
                    Ok(pcm) => {
                        let meta = CuePlaybackMeta::from_resolved(&resolved);
                        return (ResolvedSfx::External { pcm: Arc::new(pcm) }, meta, warnings);
                    }
                    Err(err) => warnings.push(format!(
                        "audio cue `{cue_id}` (`{}` in pack `{}`) failed to decode: {err}",
                        resolved.asset_path, resolved.pack
                    )),
                },
                Err(err) => warnings.push(format!(
                    "audio cue `{cue_id}` (`{}` in pack `{}`) failed to read: {err}",
                    resolved.asset_path, resolved.pack
                )),
            }
        }
    }
    let (sfx, router_warnings) = AudioRouter::resolve_sfx_with_warnings(content, cue, settings);
    warnings.extend(router_warnings);
    (sfx, CuePlaybackMeta::default_sfx(), warnings)
}

/// Synchronizes [`GameHostState`] audio settings, window focus mute state,
/// and queued [`AudioEvent`]s into the live RP2A03 bridge and external audio
/// playback entities (enforcing bounded looping SFX lifecycles).
#[allow(clippy::too_many_arguments)]
pub fn sync_audio_bridge(
    mut commands: Commands,
    mut host: ResMut<GameHostState>,
    mut bridge: ResMut<AudioBridgeState>,
    mut nsf_assets: ResMut<Assets<NsfTrackAsset>>,
    mut pcm_assets: ResMut<Assets<PcmAudioAsset>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut ext_sinks: Query<(&mut AudioSink, &CuePlaybackGain)>,
) {
    bridge.flush_pending();

    let in_match = matches!(host.session().screen(), GameScreen::Match { .. });
    if bridge.last_in_match && !in_match {
        bridge.despawn_all_looping_sfx(&mut commands);
    }
    bridge.last_in_match = in_match;

    let focused = windows.single().map_or(true, |w| w.focused);
    let audio_settings = host.settings().game.audio.clone();
    let muted = !focused && audio_settings.mute_on_unfocus;
    let gains = AudioRouter::gains(&audio_settings, muted);
    let filter = output_filter_from_setting(audio_settings.output_filter);

    if bridge.last_settings.as_ref() != Some(&audio_settings) || bridge.last_muted != muted {
        bridge.set_filter(filter);
        bridge.set_gains(gains.music, gains.sfx);
        for (mut sink, cue_gain) in &mut ext_sinks {
            let vol = compute_cue_sink_volume(gains, cue_gain.bus, cue_gain.scale);
            sink.set_volume(Volume::Linear(vol));
        }
        bridge.last_settings = Some(audio_settings.clone());
        bridge.last_muted = muted;
    }

    let events = host.drain_audio_events();
    if events.is_empty() {
        return;
    }

    for event in events {
        match event {
            AudioEvent::PlayMusic(track) => {
                if let Some(prev) = bridge.external_music_entity.take() {
                    commands.entity(prev).despawn();
                }
                let soundtrack_song = host
                    .session()
                    .league()
                    .retail
                    .as_ref()
                    .map(|r| r.nsf_track_for(track));
                let (resolved_music, meta, warnings) = resolve_music_with_cues(
                    host.content(),
                    host.audio_cues(),
                    track,
                    soundtrack_song,
                    &audio_settings,
                );
                bridge.warn_once(warnings);
                match resolved_music {
                    ResolvedMusic::BuiltinRp2a03(t) => {
                        bridge.play_music(t);
                    }
                    ResolvedMusic::Nsf { bytes, song } => {
                        bridge.stop_music();
                        let handle = nsf_assets.add(NsfTrackAsset {
                            bytes,
                            song,
                            filter,
                        });
                        let ent = commands
                            .spawn((
                                ExternalMusicEntity,
                                CuePlaybackGain {
                                    bus: AudioBus::Music,
                                    scale: 1.0,
                                },
                                AudioPlayer(handle),
                                PlaybackSettings::ONCE.with_volume(Volume::Linear(gains.music)),
                            ))
                            .id();
                        bridge.external_music_entity = Some(ent);
                    }
                    ResolvedMusic::External { pcm } => {
                        bridge.stop_music();
                        let asset = if meta.looping {
                            PcmAudioAsset::looping(pcm)
                        } else {
                            PcmAudioAsset::one_shot(pcm)
                        };
                        let handle = pcm_assets.add(asset);
                        let vol = compute_cue_sink_volume(gains, meta.bus, meta.volume_scale);
                        let playback = if meta.looping {
                            PlaybackSettings::LOOP
                        } else {
                            PlaybackSettings::ONCE
                        }
                        .with_volume(Volume::Linear(vol))
                        .with_speed(meta.pitch_speed);
                        let ent = commands
                            .spawn((
                                ExternalMusicEntity,
                                CuePlaybackGain {
                                    bus: meta.bus,
                                    scale: meta.volume_scale,
                                },
                                AudioPlayer(handle),
                                playback,
                            ))
                            .id();
                        bridge.external_music_entity = Some(ent);
                    }
                }
            }
            AudioEvent::StopMusic => {
                if let Some(prev) = bridge.external_music_entity.take() {
                    commands.entity(prev).despawn();
                }
                bridge.despawn_all_looping_sfx(&mut commands);
                bridge.stop_music();
            }
            AudioEvent::PlaySfx(cue) => {
                let (resolved_sfx, meta, warnings) =
                    resolve_sfx_with_cues(host.content(), host.audio_cues(), cue, &audio_settings);
                bridge.warn_once(warnings);
                match resolved_sfx {
                    ResolvedSfx::BuiltinRp2a03(c) => {
                        bridge.play_sfx(c);
                    }
                    ResolvedSfx::External { pcm } => {
                        let asset = if meta.looping {
                            PcmAudioAsset::looping(pcm)
                        } else {
                            PcmAudioAsset::one_shot(pcm)
                        };
                        let handle = pcm_assets.add(asset);
                        let vol = compute_cue_sink_volume(gains, meta.bus, meta.volume_scale);
                        let playback = if meta.looping {
                            PlaybackSettings::LOOP
                        } else {
                            PlaybackSettings::DESPAWN
                        }
                        .with_volume(Volume::Linear(vol))
                        .with_speed(meta.pitch_speed);
                        if meta.looping {
                            let ent = commands
                                .spawn((
                                    ExternalSfxEntity,
                                    ActiveLoopingSfx(cue),
                                    CuePlaybackGain {
                                        bus: meta.bus,
                                        scale: meta.volume_scale,
                                    },
                                    AudioPlayer(handle),
                                    playback,
                                ))
                                .id();
                            bridge.replace_looping_sfx(&mut commands, cue, ent);
                        } else {
                            commands.spawn((
                                ExternalSfxEntity,
                                CuePlaybackGain {
                                    bus: meta.bus,
                                    scale: meta.volume_scale,
                                },
                                AudioPlayer(handle),
                                playback,
                            ));
                        }
                    }
                }
            }
        }
    }
}
