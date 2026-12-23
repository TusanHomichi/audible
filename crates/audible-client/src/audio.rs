//! Desktop Bevy audio bridge wiring [`audible_audio`] (Ricoh RP2A03 hardware APU,
//! `.nsf`/`.nsfe` playback, and `.ogg`/`.wav` mod overrides) into `bevy::audio`.

use std::sync::{Arc, Mutex};

use audible_audio::{
    AudioRouter, DecodedPcm, LiveRp2a03Handle, OutputFilter, PcmSampleSource, ResolvedMusic,
    ResolvedSfx, StereoStream, decode_audio_bytes, live_rp2a03_stream, nsf_stream,
    output_filter_from_setting, silent_nes_stream,
};
use audible_core::AudioEvent;
use audible_schema::AudioSettings;
use bevy::audio::{
    AddAudioSource, AudioPlayer, AudioSink, AudioSinkPlayback, Decodable, PlaybackSettings, Volume,
};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use crate::game_host::GameHostState;

/// Persistent single-chip Ricoh RP2A03 Bevy audio asset sharing all 5 NES APU channels.
#[derive(Asset, TypePath, Clone)]
pub struct LiveRp2a03AudioAsset {
    stream: Arc<Mutex<Option<StereoStream>>>,
}

impl LiveRp2a03AudioAsset {
    fn new(stream: StereoStream) -> Self {
        Self {
            stream: Arc::new(Mutex::new(Some(stream))),
        }
    }
}

impl Decodable for LiveRp2a03AudioAsset {
    type Decoder = StereoStream;

    fn decoder(&self) -> Self::Decoder {
        self.stream
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
            .unwrap_or_else(silent_nes_stream)
    }
}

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

/// Finite or looping decoded PCM Bevy asset for `.ogg` / `.wav` mod overrides.
#[derive(Asset, TypePath, Clone, Debug)]
pub struct PcmAudioAsset {
    /// Decoded float PCM buffer from `kit-audio`.
    pub pcm: Arc<DecodedPcm>,
    /// Whether playback loops continuously.
    pub looping: bool,
}

impl Decodable for PcmAudioAsset {
    type Decoder = PcmSampleSource;

    fn decoder(&self) -> Self::Decoder {
        PcmSampleSource::new(Arc::clone(&self.pcm), self.looping)
    }
}

#[derive(Component)]
struct LiveChipEntity;

#[derive(Component)]
struct ExternalMusicEntity;

#[derive(Component)]
struct ExternalSfxEntity;

#[derive(Resource, Default)]
struct AudioBridgeState {
    chip_handle: Option<LiveRp2a03Handle>,
    external_music_entity: Option<Entity>,
    last_settings: Option<AudioSettings>,
    last_muted: bool,
}

/// Installs the live RP2A03 Bevy audio bridge systems.
pub fn plugin(app: &mut App) {
    app.add_audio_source::<LiveRp2a03AudioAsset>()
        .add_audio_source::<NsfTrackAsset>()
        .add_audio_source::<PcmAudioAsset>()
        .init_resource::<AudioBridgeState>()
        .add_systems(Startup, spawn_live_rp2a03_chip)
        .add_systems(Update, sync_audio_bridge);
}

fn spawn_live_rp2a03_chip(
    mut commands: Commands,
    mut chip_assets: ResMut<Assets<LiveRp2a03AudioAsset>>,
    mut bridge: ResMut<AudioBridgeState>,
    host: Option<Res<GameHostState>>,
) {
    let (handle, stream) = live_rp2a03_stream();
    if let Some(host) = host {
        let audio = &host.settings().game.audio;
        let gains = AudioRouter::gains(audio, false);
        handle.set_output_filter(output_filter_from_setting(audio.output_filter));
        handle.set_gains(gains.music, gains.sfx);
    }
    let asset = chip_assets.add(LiveRp2a03AudioAsset::new(stream));
    commands.spawn((
        LiveChipEntity,
        AudioPlayer(asset),
        PlaybackSettings::ONCE.with_volume(Volume::Linear(1.0)),
    ));
    bridge.chip_handle = Some(handle);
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
    let focused = windows.single().map_or(true, |w| w.focused);
    let audio_settings = host.settings().game.audio.clone();
    let muted = !focused && audio_settings.mute_on_unfocus;
    let gains = AudioRouter::gains(&audio_settings, muted);
    let filter = output_filter_from_setting(audio_settings.output_filter);

    if bridge.last_settings.as_ref() != Some(&audio_settings) || bridge.last_muted != muted {
        if let Some(chip) = &bridge.chip_handle {
            chip.set_output_filter(filter);
            chip.set_gains(gains.music, gains.sfx);
        }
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
                match AudioRouter::resolve_music(
                    host.content(),
                    track,
                    soundtrack_song,
                    &audio_settings,
                ) {
                    ResolvedMusic::BuiltinRp2a03(t) => {
                        if let Some(chip) = &bridge.chip_handle {
                            chip.play_music(t);
                        }
                    }
                    ResolvedMusic::Nsf { bytes, song } => {
                        if let Some(chip) = &bridge.chip_handle {
                            chip.stop_music();
                        }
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
                    ResolvedMusic::External { bytes } => {
                        if let Some(chip) = &bridge.chip_handle {
                            chip.stop_music();
                        }
                        match decode_audio_bytes(&bytes) {
                            Ok(pcm) => {
                                let handle = pcm_assets.add(PcmAudioAsset {
                                    pcm: Arc::new(pcm),
                                    looping: true,
                                });
                                let ent = commands
                                    .spawn((
                                        ExternalMusicEntity,
                                        AudioPlayer(handle),
                                        PlaybackSettings::ONCE
                                            .with_volume(Volume::Linear(gains.music)),
                                    ))
                                    .id();
                                bridge.external_music_entity = Some(ent);
                            }
                            Err(err) => {
                                warn!("failed to decode external music override: {err}");
                                if let Some(chip) = &bridge.chip_handle {
                                    chip.play_music(track);
                                }
                            }
                        }
                    }
                }
            }
            AudioEvent::StopMusic => {
                if let Some(prev) = bridge.external_music_entity.take() {
                    commands.entity(prev).despawn();
                }
                if let Some(chip) = &bridge.chip_handle {
                    chip.stop_music();
                }
            }
            AudioEvent::PlaySfx(cue) => {
                match AudioRouter::resolve_sfx(host.content(), cue, &audio_settings) {
                    ResolvedSfx::BuiltinRp2a03(c) => {
                        if let Some(chip) = &bridge.chip_handle {
                            chip.play_sfx(c);
                        }
                    }
                    ResolvedSfx::External { bytes } => match decode_audio_bytes(&bytes) {
                        Ok(pcm) => {
                            let handle = pcm_assets.add(PcmAudioAsset {
                                pcm: Arc::new(pcm),
                                looping: false,
                            });
                            commands.spawn((
                                ExternalSfxEntity,
                                AudioPlayer(handle),
                                PlaybackSettings::DESPAWN.with_volume(Volume::Linear(gains.sfx)),
                            ));
                        }
                        Err(err) => {
                            warn!("failed to decode external SFX override: {err}");
                            if let Some(chip) = &bridge.chip_handle {
                                chip.play_sfx(cue);
                            }
                        }
                    },
                }
            }
        }
    }
}
