//! Pure-Rust NES Ricoh RP2A03 audio synthesizer, `.nsf`/`.nsfe` player, and
//! content-pack audio router for Audible.
//!
//! Defaults to 1:1 authentic NTSC Ricoh RP2A03 hardware synthesis
//! (`Region::Ntsc`, `ResampleMode::BandLimited`, `OutputFilter::NesAnalog`),
//! while supporting `.nsf`/`.nsfe` packs and `.ogg`/`.wav` mod overrides via
//! `kit-audio`.

pub mod apu;
pub mod live;
pub mod sequencer;
pub mod trace;

use std::sync::Arc;

use audible_core::{MusicTrack, SfxCue};
use audible_schema::{AudioSettings, AudioSource, NesAudioFilter};
use kit_pack::loader::Content;
use kit_pack::source::RelPath;

pub use apu::{AUDIO_SAMPLE_RATE, NesApu, nsf_stream, render_nsf_pcm, silent_nes_stream};
pub use audible_core::ApuWrite;
pub use kit_audio::{
    AudioError, DecodedPcm, ExternalMusicSource, LiveSendError, LiveStreamStats, PcmSampleSource,
    Source, StereoStream, decode_audio_bytes, decode_audio_file,
};
pub use live::{
    LiveRp2a03Command, LiveRp2a03Handle, LiveRp2a03Session, LiveRp2a03Stats, live_rp2a03_stream,
};
pub use rp2a03::{
    Apu, ApuChannelSnapshot, NsfError, NsfFile, NsfPlayer, OutputFilter, Region, ResampleMode,
    Rp2a03,
};
pub use trace::{MAX_INIT_CYCLES, MAX_PLAY_CYCLES, NsfFrameTrace, NsfRegisterTracer, TraceError};

/// Effective linear gains (`0.0..=1.0`) derived from [`AudioSettings`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChannelGains {
    /// Combined master × music gain.
    pub music: f32,
    /// Combined master × SFX gain.
    pub sfx: f32,
}

/// Converts Audible's persisted [`NesAudioFilter`] setting into `rp2a03`'s [`OutputFilter`].
#[must_use]
pub const fn output_filter_from_setting(filter: NesAudioFilter) -> OutputFilter {
    match filter {
        NesAudioFilter::NesAnalog => OutputFilter::NesAnalog,
        NesAudioFilter::DcBlock => OutputFilter::DcBlock,
        NesAudioFilter::Off => OutputFilter::None,
    }
}

/// Resolved playback source for a logical [`MusicTrack`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedMusic {
    /// Built-in clean-room NES RP2A03 register sequencer on the live chip.
    BuiltinRp2a03(MusicTrack),
    /// Authentic `.nsf` or `.nsfe` soundtrack loaded from a mounted pack.
    Nsf {
        /// Raw `.nsf` / `.nsfe` bytes read from the mounted pack.
        bytes: Arc<[u8]>,
        /// Optional 1-based song number override (None = file's starting song).
        song: Option<u8>,
    },
    /// External `.ogg` or `.wav` mod override read from a mounted pack.
    External {
        /// Raw encoded audio bytes for streaming/decoding via `kit-audio`.
        bytes: Arc<[u8]>,
    },
}

/// Resolved playback source for a logical [`SfxCue`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedSfx {
    /// Built-in authentic RP2A03 hardware SFX triggered directly on the live chip.
    BuiltinRp2a03(SfxCue),
    /// External `.wav` or `.ogg` mod override read from a mounted pack.
    External {
        /// Raw encoded audio bytes decoded via `kit-audio`.
        bytes: Arc<[u8]>,
    },
}

/// Resolves logical music and SFX cues against mounted `kit-pack` content
/// according to [`AudioSettings`].
pub struct AudioRouter;

impl AudioRouter {
    /// Computes linear gains (`0.0..=1.0`) from `settings`, applying `muted` when unfocused.
    #[must_use]
    pub fn gains(settings: &AudioSettings, muted: bool) -> ChannelGains {
        if muted {
            return ChannelGains {
                music: 0.0,
                sfx: 0.0,
            };
        }
        let master = f32::from(settings.master_volume.min(100)) / 100.0;
        let music = master * (f32::from(settings.music_volume.min(100)) / 100.0);
        let sfx = master * (f32::from(settings.sfx_volume.min(100)) / 100.0);
        ChannelGains { music, sfx }
    }

    /// Resolves `track` against optional mounted `content` using `settings`.
    ///
    /// Under the default [`AudioSource::AuthenticRp2a03`], per-track pack
    /// `.nsfe`/`.nsf` overrides take priority, then a mounted multi-track
    /// `audio/soundtrack.nsf` when `soundtrack_song` is `Some(song)`, falling
    /// back to the built-in live RP2A03 register sequencer so unmodded playback
    /// is always 100% authentic NES hardware audio. Under
    /// [`AudioSource::ModOverride`], pack `.ogg`/`.wav` assets win first.
    #[must_use]
    pub fn resolve_music(
        content: Option<&Content>,
        track: MusicTrack,
        soundtrack_song: Option<u8>,
        settings: &AudioSettings,
    ) -> ResolvedMusic {
        let stem = track.asset_stem();
        let nsf = content.and_then(|c| {
            read_first_asset(
                c,
                &[
                    format!("audio/music/{stem}.nsfe"),
                    format!("audio/music/{stem}.nsf"),
                ],
            )
            .map(|bytes| ResolvedMusic::Nsf { bytes, song: None })
            .or_else(|| {
                let song = soundtrack_song?;
                read_first_asset(c, &["audio/soundtrack.nsf".to_owned()]).map(|bytes| {
                    ResolvedMusic::Nsf {
                        bytes,
                        song: Some(song),
                    }
                })
            })
        });
        let external = content.and_then(|c| {
            read_first_asset(
                c,
                &[
                    format!("audio/music/{stem}.ogg"),
                    format!("audio/music/{stem}.wav"),
                ],
            )
            .map(|bytes| ResolvedMusic::External { bytes })
        });
        match settings.source {
            AudioSource::AuthenticRp2a03 => nsf.unwrap_or(ResolvedMusic::BuiltinRp2a03(track)),
            AudioSource::ModOverride => external
                .or(nsf)
                .unwrap_or(ResolvedMusic::BuiltinRp2a03(track)),
        }
    }

    /// Resolves `cue` against optional mounted `content` using `settings`.
    #[must_use]
    pub fn resolve_sfx(
        content: Option<&Content>,
        cue: SfxCue,
        settings: &AudioSettings,
    ) -> ResolvedSfx {
        let stem = cue.asset_stem();
        let external = content.and_then(|c| {
            read_first_asset(
                c,
                &[
                    format!("audio/sfx/{stem}.wav"),
                    format!("audio/sfx/{stem}.ogg"),
                ],
            )
            .map(|bytes| ResolvedSfx::External { bytes })
        });
        match settings.source {
            AudioSource::AuthenticRp2a03 => ResolvedSfx::BuiltinRp2a03(cue),
            AudioSource::ModOverride => external.unwrap_or(ResolvedSfx::BuiltinRp2a03(cue)),
        }
    }
}

fn read_first_asset(content: &Content, paths: &[String]) -> Option<Arc<[u8]>> {
    for raw in paths {
        let Ok(rel) = RelPath::parse(raw) else {
            continue;
        };
        let Some(asset) = content.asset(&rel) else {
            continue;
        };
        if let Ok(bytes) = asset.read() {
            return Some(bytes.into());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_prefer_authentic_rp2a03_and_nes_analog_filter() {
        let settings = AudioSettings::default();
        assert_eq!(settings.source, AudioSource::AuthenticRp2a03);
        assert_eq!(
            output_filter_from_setting(settings.output_filter),
            OutputFilter::NesAnalog
        );
        assert_eq!(
            AudioRouter::resolve_music(None, MusicTrack::Title, Some(32), &settings),
            ResolvedMusic::BuiltinRp2a03(MusicTrack::Title)
        );
        assert_eq!(
            AudioRouter::resolve_sfx(None, SfxCue::Whistle, &settings),
            ResolvedSfx::BuiltinRp2a03(SfxCue::Whistle)
        );
    }

    #[test]
    fn gains_scale_with_master_and_mute_cleanly() {
        let settings = AudioSettings {
            master_volume: 50,
            music_volume: 80,
            sfx_volume: 100,
            ..AudioSettings::default()
        };
        let gains = AudioRouter::gains(&settings, false);
        assert!((gains.music - 0.40).abs() < 1e-6);
        assert!((gains.sfx - 0.50).abs() < 1e-6);
        assert_eq!(
            AudioRouter::gains(&settings, true),
            ChannelGains {
                music: 0.0,
                sfx: 0.0
            }
        );
    }
}
