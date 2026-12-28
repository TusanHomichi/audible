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
use kit_audio::pcm::linear_gain_percent;
use kit_pack::loader::Content;
use kit_pack::source::RelPath;

pub use apu::{
    AUDIO_SAMPLE_RATE, NesApu, NsfStreamError, nsf_stream, render_nsf_pcm, silent_nes_stream,
};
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
#[derive(Debug, Clone, PartialEq)]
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
    /// External `.ogg` or `.wav` mod override decoded via `kit-audio`.
    External {
        /// Decoded PCM audio ready for playback.
        pcm: Arc<DecodedPcm>,
    },
}

/// Resolved playback source for a logical [`SfxCue`].
#[derive(Debug, Clone, PartialEq)]
pub enum ResolvedSfx {
    /// Built-in authentic RP2A03 hardware SFX triggered directly on the live chip.
    BuiltinRp2a03(SfxCue),
    /// External `.wav` or `.ogg` mod override decoded via `kit-audio`.
    External {
        /// Decoded PCM audio ready for playback.
        pcm: Arc<DecodedPcm>,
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
        ChannelGains {
            music: linear_gain_percent(settings.master_volume, settings.music_volume),
            sfx: linear_gain_percent(settings.master_volume, settings.sfx_volume),
        }
    }

    /// Resolves `track` against optional mounted `content` using `settings`.
    ///
    /// Under the default [`AudioSource::AuthenticRp2a03`], per-track pack
    /// `.nsfe`/`.nsf` overrides take priority (highest layer first, falling
    /// back across formats within a layer on read/parse error), then a mounted
    /// multi-track `audio/soundtrack.nsf` when `soundtrack_song` is
    /// `Some(song)`, falling back to the built-in live RP2A03 register
    /// sequencer so unmodded playback is always 100% authentic NES hardware
    /// audio. Under [`AudioSource::ModOverride`], pack `.ogg`/`.wav` assets win
    /// first with layer-first precedence and within-layer format fallback on
    /// read/decode error.
    #[must_use]
    pub fn resolve_music(
        content: Option<&Content>,
        track: MusicTrack,
        soundtrack_song: Option<u8>,
        settings: &AudioSettings,
    ) -> ResolvedMusic {
        Self::resolve_music_with_warnings(content, track, soundtrack_song, settings).0
    }

    /// Resolves `track` like [`Self::resolve_music`] and also returns
    /// actionable warnings for any higher-priority candidate that failed to
    /// read, parse, or decode before falling back.
    #[must_use]
    pub fn resolve_music_with_warnings(
        content: Option<&Content>,
        track: MusicTrack,
        soundtrack_song: Option<u8>,
        settings: &AudioSettings,
    ) -> (ResolvedMusic, Vec<String>) {
        let mut warnings = Vec::new();
        let stem = track.asset_stem();
        let resolve_nsf = |warnings: &mut Vec<String>| {
            content.and_then(|c| {
                read_first_valid_nsf(
                    c,
                    &[
                        format!("audio/music/{stem}.nsfe"),
                        format!("audio/music/{stem}.nsf"),
                    ],
                    warnings,
                )
                .map(|bytes| ResolvedMusic::Nsf { bytes, song: None })
                .or_else(|| {
                    let song = soundtrack_song?;
                    read_first_valid_nsf(c, &["audio/soundtrack.nsf".to_owned()], warnings).map(
                        |bytes| ResolvedMusic::Nsf {
                            bytes,
                            song: Some(song),
                        },
                    )
                })
            })
        };
        let resolved = match settings.source {
            AudioSource::AuthenticRp2a03 => {
                resolve_nsf(&mut warnings).unwrap_or(ResolvedMusic::BuiltinRp2a03(track))
            }
            AudioSource::ModOverride => content
                .and_then(|c| {
                    read_first_decoded_audio(
                        c,
                        &[
                            format!("audio/music/{stem}.ogg"),
                            format!("audio/music/{stem}.wav"),
                        ],
                        &mut warnings,
                    )
                    .map(|pcm| ResolvedMusic::External { pcm })
                })
                .or_else(|| resolve_nsf(&mut warnings))
                .unwrap_or(ResolvedMusic::BuiltinRp2a03(track)),
        };
        (resolved, warnings)
    }

    /// Resolves `cue` against optional mounted `content` using `settings`.
    #[must_use]
    pub fn resolve_sfx(
        content: Option<&Content>,
        cue: SfxCue,
        settings: &AudioSettings,
    ) -> ResolvedSfx {
        Self::resolve_sfx_with_warnings(content, cue, settings).0
    }

    /// Resolves `cue` like [`Self::resolve_sfx`] and also returns actionable
    /// warnings for any higher-priority candidate that failed to read or
    /// decode before falling back.
    #[must_use]
    pub fn resolve_sfx_with_warnings(
        content: Option<&Content>,
        cue: SfxCue,
        settings: &AudioSettings,
    ) -> (ResolvedSfx, Vec<String>) {
        let mut warnings = Vec::new();
        let resolved = match settings.source {
            AudioSource::AuthenticRp2a03 => ResolvedSfx::BuiltinRp2a03(cue),
            AudioSource::ModOverride => {
                let stem = cue.asset_stem();
                content
                    .and_then(|c| {
                        read_first_decoded_audio(
                            c,
                            &[
                                format!("audio/sfx/{stem}.wav"),
                                format!("audio/sfx/{stem}.ogg"),
                            ],
                            &mut warnings,
                        )
                        .map(|pcm| ResolvedSfx::External { pcm })
                    })
                    .unwrap_or(ResolvedSfx::BuiltinRp2a03(cue))
            }
        };
        (resolved, warnings)
    }
}

fn read_first_candidate<T>(
    content: &Content,
    paths: &[String],
    warnings: &mut Vec<String>,
    mut decode: impl FnMut(Vec<u8>) -> Result<T, String>,
) -> Option<T> {
    let parsed: Vec<RelPath> = paths
        .iter()
        .filter_map(|raw| RelPath::parse(raw).ok())
        .collect();
    let refs: Vec<&RelPath> = parsed.iter().collect();
    for asset in content.resolve_all_candidates(&refs) {
        let bytes = match asset.read() {
            Ok(bytes) => bytes,
            Err(err) => {
                warnings.push(format!(
                    "skipping unreadable audio asset `{}` from pack `{}`: {err}",
                    asset.file.as_str(),
                    asset.pack
                ));
                continue;
            }
        };
        match decode(bytes) {
            Ok(decoded) => return Some(decoded),
            Err(err) => {
                warnings.push(format!(
                    "skipping invalid audio asset `{}` from pack `{}`: {err}",
                    asset.file.as_str(),
                    asset.pack
                ));
            }
        }
    }
    None
}

fn read_first_valid_nsf(
    content: &Content,
    paths: &[String],
    warnings: &mut Vec<String>,
) -> Option<Arc<[u8]>> {
    read_first_candidate(content, paths, warnings, |bytes| {
        if let Err(err) = NsfFile::parse(&bytes) {
            return Err(format!("NSF/NSFE parse error: {err}"));
        }
        Ok(bytes.into())
    })
}

fn read_first_decoded_audio(
    content: &Content,
    paths: &[String],
    warnings: &mut Vec<String>,
) -> Option<Arc<DecodedPcm>> {
    read_first_candidate(content, paths, warnings, |bytes| {
        decode_audio_bytes(&bytes)
            .map(Arc::new)
            .map_err(|err| format!("audio decode error: {err}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use audible_schema::AudibleExt;
    use kit_audio::pcm::encode_wav_pcm16;
    use kit_pack::catalog::PackCatalog;
    use kit_pack::content::ContentSpec;
    use kit_pack::loader::LoadOptions;
    use kit_pack::num::FloatPolicy;
    use kit_pack::resolver::PlanStatus;
    use kit_pack::ty::{DocSpec, Extras, Layout, PackSpec, StructTy, Ty};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;

    fn minimal_audio_spec() -> ContentSpec {
        let mut docs = BTreeMap::new();
        docs.insert(
            "meta".to_owned(),
            DocSpec {
                root: Ty::Struct(StructTy::of(vec![])),
                floats: FloatPolicy::Disallow,
                layout: Layout::File,
                extras: Extras::Refuse,
            },
        );
        ContentSpec::builder(PackSpec {
            docs,
            budgets: Vec::new(),
        })
        .file("meta", "meta.json")
        .build()
        .expect("minimal audio spec")
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, bytes).expect("write fixture file");
    }

    fn mount_layers(dirs: &[&Path]) -> Content {
        let mut catalog = PackCatalog::<AudibleExt>::open_dirs(dirs).expect("open test packs");
        let plan = catalog.plan_in_order(&[]);
        assert_eq!(plan.status, PlanStatus::Ready);
        catalog
            .load_plan(&minimal_audio_spec(), &plan, &LoadOptions::default())
            .expect("mount test packs")
    }

    fn synthetic_wav(sample: i16) -> Vec<u8> {
        let samples = [sample; 64];
        encode_wav_pcm16(2, AUDIO_SAMPLE_RATE, &samples).expect("encode synthetic wav")
    }

    fn synthetic_nsf(tag_byte: u8) -> Vec<u8> {
        let mut nsf = vec![0u8; 128 + 16];
        nsf[0..5].copy_from_slice(b"NESM\x1A");
        nsf[5] = 1;
        nsf[6] = 1;
        nsf[7] = 1;
        nsf[8..10].copy_from_slice(&0x8000u16.to_le_bytes());
        nsf[10..12].copy_from_slice(&0x8000u16.to_le_bytes());
        nsf[12..14].copy_from_slice(&0x8001u16.to_le_bytes());
        nsf[0x6E..0x70].copy_from_slice(&16_639u16.to_le_bytes());
        nsf[128] = 0x60;
        nsf[129] = 0x60;
        nsf[130] = tag_byte;
        nsf
    }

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

    #[test]
    fn higher_overlay_wav_beats_lower_layer_ogg_for_music() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path().join("base");
        let overlay = tmp.path().join("overlay");

        write_file(
            &base.join("mod.json"),
            br#"{"schema_version":1,"id":"base","name":"Base","version":"1.0.0","kind":"base"}"#,
        );
        write_file(&base.join("meta.json"), b"{}");
        let base_audio = synthetic_wav(4_000);
        write_file(&base.join("audio/music/title.ogg"), &base_audio);

        write_file(
            &overlay.join("mod.json"),
            br#"{"schema_version":1,"id":"ov","name":"Overlay","version":"1.0.0","kind":"overlay"}"#,
        );
        let overlay_audio = synthetic_wav(20_000);
        write_file(
            &overlay.join("assets/audio/music/title.wav"),
            &overlay_audio,
        );

        let content = mount_layers(&[base.as_path(), overlay.as_path()]);
        let settings = AudioSettings {
            source: AudioSource::ModOverride,
            ..AudioSettings::default()
        };
        let expected_overlay = decode_audio_bytes(&overlay_audio).expect("decode overlay wav");

        let resolved =
            AudioRouter::resolve_music(Some(&content), MusicTrack::Title, None, &settings);
        assert_eq!(
            resolved,
            ResolvedMusic::External {
                pcm: Arc::new(expected_overlay)
            }
        );
    }

    #[test]
    fn higher_overlay_ogg_beats_lower_layer_wav_for_sfx() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path().join("base");
        let overlay = tmp.path().join("overlay");

        write_file(
            &base.join("mod.json"),
            br#"{"schema_version":1,"id":"base","name":"Base","version":"1.0.0","kind":"base"}"#,
        );
        write_file(&base.join("meta.json"), b"{}");
        write_file(&base.join("audio/sfx/whistle.wav"), &synthetic_wav(3_000));

        write_file(
            &overlay.join("mod.json"),
            br#"{"schema_version":1,"id":"ov","name":"Overlay","version":"1.0.0","kind":"overlay"}"#,
        );
        let overlay_audio = synthetic_wav(18_000);
        write_file(
            &overlay.join("assets/audio/sfx/whistle.ogg"),
            &overlay_audio,
        );

        let content = mount_layers(&[base.as_path(), overlay.as_path()]);
        let settings = AudioSettings {
            source: AudioSource::ModOverride,
            ..AudioSettings::default()
        };
        let expected_overlay = decode_audio_bytes(&overlay_audio).expect("decode overlay sfx");

        let resolved = AudioRouter::resolve_sfx(Some(&content), SfxCue::Whistle, &settings);
        assert_eq!(
            resolved,
            ResolvedSfx::External {
                pcm: Arc::new(expected_overlay)
            }
        );
    }

    #[test]
    fn corrupt_preferred_format_falls_back_within_same_layer_before_lower_layer() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path().join("base");
        let overlay = tmp.path().join("overlay");

        write_file(
            &base.join("mod.json"),
            br#"{"schema_version":1,"id":"base","name":"Base","version":"1.0.0","kind":"base"}"#,
        );
        write_file(&base.join("meta.json"), b"{}");
        write_file(&base.join("audio/music/title.ogg"), &synthetic_wav(4_000));

        write_file(
            &overlay.join("mod.json"),
            br#"{"schema_version":1,"id":"ov","name":"Overlay","version":"1.0.0","kind":"overlay"}"#,
        );
        write_file(
            &overlay.join("assets/audio/music/title.ogg"),
            b"corrupt-ogg",
        );
        let overlay_wav = synthetic_wav(22_000);
        write_file(&overlay.join("assets/audio/music/title.wav"), &overlay_wav);

        let content = mount_layers(&[base.as_path(), overlay.as_path()]);
        let settings = AudioSettings {
            source: AudioSource::ModOverride,
            ..AudioSettings::default()
        };
        let expected_overlay = decode_audio_bytes(&overlay_wav).expect("decode overlay wav");

        let resolved =
            AudioRouter::resolve_music(Some(&content), MusicTrack::Title, None, &settings);
        assert_eq!(
            resolved,
            ResolvedMusic::External {
                pcm: Arc::new(expected_overlay)
            }
        );
    }

    #[test]
    fn higher_overlay_nsf_beats_lower_layer_nsfe_and_skips_corrupt_nsfe() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path().join("base");
        let overlay = tmp.path().join("overlay");

        write_file(
            &base.join("mod.json"),
            br#"{"schema_version":1,"id":"base","name":"Base","version":"1.0.0","kind":"base"}"#,
        );
        write_file(&base.join("meta.json"), b"{}");
        write_file(&base.join("audio/music/title.nsfe"), &synthetic_nsf(0x11));

        write_file(
            &overlay.join("mod.json"),
            br#"{"schema_version":1,"id":"ov","name":"Overlay","version":"1.0.0","kind":"overlay"}"#,
        );
        write_file(&overlay.join("assets/audio/music/title.nsfe"), b"bad-nsfe");
        let overlay_nsf = synthetic_nsf(0x22);
        write_file(&overlay.join("assets/audio/music/title.nsf"), &overlay_nsf);

        let content = mount_layers(&[base.as_path(), overlay.as_path()]);
        let settings = AudioSettings::default();

        let (resolved, warnings) = AudioRouter::resolve_music_with_warnings(
            Some(&content),
            MusicTrack::Title,
            None,
            &settings,
        );
        assert_eq!(
            resolved,
            ResolvedMusic::Nsf {
                bytes: overlay_nsf.into(),
                song: None,
            }
        );
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("title.nsfe") && warnings[0].contains("NSF/NSFE"),
            "expected actionable parse warning, got: {warnings:?}"
        );
    }
}
