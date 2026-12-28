//! Desktop Bevy audio bridge wiring [`audible_audio`] (Ricoh RP2A03 hardware APU,
//! `.nsf`/`.nsfe` playback, and `.ogg`/`.wav` mod overrides) into `bevy::audio`
//! via `kit-bevy-shell::audio`.

use std::collections::HashSet;
use std::num::NonZeroU32;
use std::sync::Arc;

use audible_audio::{
    AUDIO_SAMPLE_RATE, AudioRouter, LiveRp2a03Handle, LiveSendError, OutputFilter, ResolvedMusic,
    ResolvedSfx, StereoStream, decode_audio_bytes, live_rp2a03_stream, nsf_stream,
    output_filter_from_setting, silent_nes_stream,
};
use audible_core::{AudioEvent, MusicTrack, SfxCue};
use audible_schema::AudioSettings;
use bevy::audio::{
    AddAudioSource, AudioPlayer, AudioSink, AudioSinkPlayback, Decodable, PlaybackSettings, Volume,
};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use kit_bevy_shell::audio::{KitAudioAssetsPlugin, PcmAudioAsset, SingleUseStreamAsset};
use kit_pack::loader::Content;
use kit_ui::AudioCueTable;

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

#[derive(Resource, Default)]
struct AudioBridgeState {
    chip_handle: Option<LiveRp2a03Handle>,
    pending: PendingChipControls,
    external_music_entity: Option<Entity>,
    last_settings: Option<AudioSettings>,
    last_muted: bool,
    warned_audio_errors: HashSet<String>,
}

impl AudioBridgeState {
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
/// (`"music.<stem>"`) first, then falling back to [`AudioRouter::resolve_music_with_warnings`].
///
/// Returns `(resolved_music, cue_volume_scale, warnings)`.
#[must_use]
pub fn resolve_music_with_cues(
    content: Option<&Content>,
    audio_cues: &AudioCueTable,
    track: MusicTrack,
    soundtrack_song: Option<u8>,
    settings: &AudioSettings,
) -> (ResolvedMusic, f32, Vec<String>) {
    let mut warnings = Vec::new();
    let cue_id = format!("music.{}", track.asset_stem());
    if let Some(c) = content
        && let Some(resolved) = resolve_audio_cue(audio_cues, &cue_id, c)
        && let Some(asset) = c.asset(&resolved.asset_path)
    {
        match asset.read() {
            Ok(bytes) => match decode_audio_bytes(&bytes) {
                Ok(pcm) => {
                    let scale = f32::from(resolved.volume_pct) / 100.0;
                    return (
                        ResolvedMusic::External { pcm: Arc::new(pcm) },
                        scale,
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
    let (music, router_warnings) =
        AudioRouter::resolve_music_with_warnings(content, track, soundtrack_song, settings);
    warnings.extend(router_warnings);
    (music, 1.0, warnings)
}

/// Resolves SFX playback by consulting the pack's logical [`AudioCueTable`]
/// (`"sfx.<stem>"`) first, then falling back to [`AudioRouter::resolve_sfx_with_warnings`].
///
/// Returns `(resolved_sfx, cue_volume_scale, warnings)`.
#[must_use]
pub fn resolve_sfx_with_cues(
    content: Option<&Content>,
    audio_cues: &AudioCueTable,
    cue: SfxCue,
    settings: &AudioSettings,
) -> (ResolvedSfx, f32, Vec<String>) {
    let mut warnings = Vec::new();
    let cue_id = format!("sfx.{}", cue.asset_stem());
    if let Some(c) = content
        && let Some(resolved) = resolve_audio_cue(audio_cues, &cue_id, c)
        && let Some(asset) = c.asset(&resolved.asset_path)
    {
        match asset.read() {
            Ok(bytes) => match decode_audio_bytes(&bytes) {
                Ok(pcm) => {
                    let scale = f32::from(resolved.volume_pct) / 100.0;
                    return (
                        ResolvedSfx::External { pcm: Arc::new(pcm) },
                        scale,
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
    let (sfx, router_warnings) = AudioRouter::resolve_sfx_with_warnings(content, cue, settings);
    warnings.extend(router_warnings);
    (sfx, 1.0, warnings)
}

#[allow(clippy::too_many_arguments)]
fn sync_audio_bridge(
    mut commands: Commands,
    mut host: ResMut<GameHostState>,
    mut bridge: ResMut<AudioBridgeState>,
    mut nsf_assets: ResMut<Assets<NsfTrackAsset>>,
    mut pcm_assets: ResMut<Assets<PcmAudioAsset>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut ext_music_sinks: Query<&mut AudioSink, With<ExternalMusicEntity>>,
    mut ext_sfx_sinks: Query<
        &mut AudioSink,
        (With<ExternalSfxEntity>, Without<ExternalMusicEntity>),
    >,
) {
    bridge.flush_pending();

    let focused = windows.single().map_or(true, |w| w.focused);
    let audio_settings = host.settings().game.audio.clone();
    let muted = !focused && audio_settings.mute_on_unfocus;
    let gains = AudioRouter::gains(&audio_settings, muted);
    let filter = output_filter_from_setting(audio_settings.output_filter);

    if bridge.last_settings.as_ref() != Some(&audio_settings) || bridge.last_muted != muted {
        bridge.set_filter(filter);
        bridge.set_gains(gains.music, gains.sfx);
        for mut sink in &mut ext_music_sinks {
            sink.set_volume(Volume::Linear(gains.music));
        }
        for mut sink in &mut ext_sfx_sinks {
            sink.set_volume(Volume::Linear(gains.sfx));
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
                let (resolved_music, cue_scale, warnings) = resolve_music_with_cues(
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
                                AudioPlayer(handle),
                                PlaybackSettings::ONCE.with_volume(Volume::Linear(gains.music)),
                            ))
                            .id();
                        bridge.external_music_entity = Some(ent);
                    }
                    ResolvedMusic::External { pcm } => {
                        bridge.stop_music();
                        let handle = pcm_assets.add(PcmAudioAsset::looping(pcm));
                        let ent = commands
                            .spawn((
                                ExternalMusicEntity,
                                AudioPlayer(handle),
                                PlaybackSettings::ONCE
                                    .with_volume(Volume::Linear(gains.music * cue_scale)),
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
                bridge.stop_music();
            }
            AudioEvent::PlaySfx(cue) => {
                let (resolved_sfx, cue_scale, warnings) =
                    resolve_sfx_with_cues(host.content(), host.audio_cues(), cue, &audio_settings);
                bridge.warn_once(warnings);
                match resolved_sfx {
                    ResolvedSfx::BuiltinRp2a03(c) => {
                        bridge.play_sfx(c);
                    }
                    ResolvedSfx::External { pcm } => {
                        let handle = pcm_assets.add(PcmAudioAsset::one_shot(pcm));
                        commands.spawn((
                            ExternalSfxEntity,
                            AudioPlayer(handle),
                            PlaybackSettings::DESPAWN
                                .with_volume(Volume::Linear(gains.sfx * cue_scale)),
                        ));
                    }
                }
            }
        }
    }
}
