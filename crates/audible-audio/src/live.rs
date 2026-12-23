//! Persistent single-chip Ricoh RP2A03 audio session sharing all 5 NES APU
//! hardware channels between live music and sound effects over one
//! [`kit_audio::StereoStream`].

use std::num::NonZeroU32;

use audible_core::{MusicTrack, SfxCue};
use kit_audio::{
    LiveAudioEngine, LiveSendError, LiveStreamConfig, LiveStreamHandle, LiveStreamStats,
    StereoStream, live_stereo_stream,
};
use rp2a03::{ApuChannelSnapshot, OutputFilter};

use crate::apu::{AUDIO_SAMPLE_RATE, NesApu};
use crate::sequencer::NesSequencer;

/// Stereo frames rendered per 60 Hz NES NMI tick (`48_000 / 60 = 800`).
const FRAMES_PER_NMI_TICK: usize = (AUDIO_SAMPLE_RATE as usize) / 60;

/// Commands accepted by a running [`LiveRp2a03Session`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LiveRp2a03Command {
    /// Start or switch to a built-in NES RP2A03 music track.
    PlayMusic(MusicTrack),
    /// Silence music playback on the shared RP2A03 chip.
    StopMusic,
    /// Trigger a built-in hardware SFX cue on Pulse 2 / Noise.
    PlaySfx(SfxCue),
    /// Update relative music and SFX mix gains (`0.0..=1.0`).
    SetGains {
        /// Combined master × music linear gain.
        music: f32,
        /// Combined master × SFX linear gain.
        sfx: f32,
    },
    /// Change the RP2A03 hardware analog output filter live.
    SetOutputFilter(OutputFilter),
    /// Reset the RP2A03 chip and sequencer completely.
    Reset,
}

/// Runtime telemetry counters for verifying live RP2A03 playback.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LiveRp2a03Stats {
    /// Number of music track transitions executed.
    pub music_starts: u64,
    /// Number of SFX cues triggered.
    pub sfx_triggers: u64,
    /// Number of 60 Hz NMI register updates executed.
    pub nmi_ticks: u64,
}

/// Persistent single-APU Ricoh RP2A03 session driving both music and SFX through
/// one hardware-accurate `rp2a03::Rp2a03` chip.
#[derive(Debug, Clone)]
pub struct LiveRp2a03Session {
    apu: NesApu,
    sequencer: NesSequencer,
    frames_until_nmi: usize,
    stats: LiveRp2a03Stats,
}

impl Default for LiveRp2a03Session {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveRp2a03Session {
    /// Creates an idle live RP2A03 session with NTSC 1:1 hardware defaults.
    #[must_use]
    pub fn new() -> Self {
        Self {
            apu: NesApu::new(),
            sequencer: NesSequencer::new(),
            frames_until_nmi: 0,
            stats: LiveRp2a03Stats::default(),
        }
    }

    /// Returns runtime telemetry counters.
    #[must_use]
    pub const fn stats(&self) -> LiveRp2a03Stats {
        self.stats
    }

    /// Returns a read-only snapshot of all 5 hardware RP2A03 channels.
    #[must_use]
    pub fn channel_snapshot(&self) -> ApuChannelSnapshot {
        self.apu.inner().apu().snapshot()
    }

    /// Applies a single [`LiveRp2a03Command`] synchronously.
    pub fn apply(&mut self, cmd: LiveRp2a03Command) {
        match cmd {
            LiveRp2a03Command::PlayMusic(track) => {
                self.sequencer.play_music(track, self.apu.inner_mut());
                self.frames_until_nmi = 0;
                self.stats.music_starts += 1;
            }
            LiveRp2a03Command::StopMusic => {
                self.sequencer.stop_music(self.apu.inner_mut());
            }
            LiveRp2a03Command::PlaySfx(cue) => {
                self.sequencer.trigger_sfx(cue, self.apu.inner_mut());
                self.frames_until_nmi = 0;
                self.stats.sfx_triggers += 1;
            }
            LiveRp2a03Command::SetGains { music, sfx } => {
                self.sequencer.set_gains(music, sfx);
            }
            LiveRp2a03Command::SetOutputFilter(filter) => {
                self.apu.set_output_filter(filter);
            }
            LiveRp2a03Command::Reset => {
                self.sequencer.reset(self.apu.inner_mut());
                self.frames_until_nmi = 0;
            }
        }
    }

    /// Renders stereo interleaved `f32` samples at [`AUDIO_SAMPLE_RATE`] (`48 kHz`),
    /// clocking the 60 Hz NES sequencer precisely at every 800-frame NMI boundary.
    pub fn render_stereo(&mut self, interleaved_out: &mut [f32]) {
        if !self.sequencer.is_active() {
            interleaved_out.fill(0.0);
            return;
        }
        let total_frames = interleaved_out.len() / 2;
        let mut frame_pos = 0usize;
        while frame_pos < total_frames {
            if self.frames_until_nmi == 0 {
                self.sequencer.tick_60hz(self.apu.inner_mut());
                self.stats.nmi_ticks += 1;
                self.frames_until_nmi = FRAMES_PER_NMI_TICK;
            }
            let take = (total_frames - frame_pos).min(self.frames_until_nmi);
            let start = frame_pos * 2;
            let end = (frame_pos + take) * 2;
            self.apu.render_stereo(&mut interleaved_out[start..end]);
            frame_pos += take;
            self.frames_until_nmi -= take;
        }
        if !interleaved_out.len().is_multiple_of(2)
            && let Some(last) = interleaved_out.last_mut()
        {
            *last = 0.0;
        }
    }
}

impl LiveAudioEngine for LiveRp2a03Session {
    type Command = LiveRp2a03Command;

    fn apply(&mut self, cmd: Self::Command) {
        LiveRp2a03Session::apply(self, cmd);
    }

    fn render_stereo(&mut self, interleaved_out: &mut [f32]) {
        LiveRp2a03Session::render_stereo(self, interleaved_out);
    }
}

/// Thread-safe control handle for a streaming [`LiveRp2a03Session`] backed by
/// [`kit_audio::LiveStreamHandle`].
#[derive(Clone, Debug)]
pub struct LiveRp2a03Handle {
    inner: LiveStreamHandle<LiveRp2a03Command>,
}

impl LiveRp2a03Handle {
    /// Attempts to enqueue a command without blocking the audio callback.
    ///
    /// Returns [`LiveSendError::Full`] if the bounded queue is saturated or
    /// [`LiveSendError::Disconnected`] if the stream was shut down or dropped.
    pub fn try_send(&self, cmd: LiveRp2a03Command) -> Result<(), LiveSendError<LiveRp2a03Command>> {
        self.inner.try_send(cmd)
    }

    /// Starts or switches to `track` on the shared RP2A03 chip.
    pub fn play_music(&self, track: MusicTrack) -> Result<(), LiveSendError<LiveRp2a03Command>> {
        self.try_send(LiveRp2a03Command::PlayMusic(track))
    }

    /// Silences music playback on the shared RP2A03 chip.
    pub fn stop_music(&self) -> Result<(), LiveSendError<LiveRp2a03Command>> {
        self.try_send(LiveRp2a03Command::StopMusic)
    }

    /// Triggers a one-shot hardware SFX cue on the shared RP2A03 chip.
    pub fn play_sfx(&self, cue: SfxCue) -> Result<(), LiveSendError<LiveRp2a03Command>> {
        self.try_send(LiveRp2a03Command::PlaySfx(cue))
    }

    /// Updates relative music and SFX mix gains (`0.0..=1.0`).
    pub fn set_gains(&self, music: f32, sfx: f32) -> Result<(), LiveSendError<LiveRp2a03Command>> {
        self.try_send(LiveRp2a03Command::SetGains { music, sfx })
    }

    /// Updates the RP2A03 analog output filter mode live.
    pub fn set_output_filter(
        &self,
        filter: OutputFilter,
    ) -> Result<(), LiveSendError<LiveRp2a03Command>> {
        self.try_send(LiveRp2a03Command::SetOutputFilter(filter))
    }

    /// Resets the RP2A03 chip and sequencer.
    pub fn reset(&self) -> Result<(), LiveSendError<LiveRp2a03Command>> {
        self.try_send(LiveRp2a03Command::Reset)
    }

    /// Requests clean stream shutdown.
    pub fn shutdown(&self) {
        self.inner.shutdown();
    }

    /// Returns `true` while the stream has not been shut down or dropped.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }

    /// Returns live stream transport telemetry.
    #[must_use]
    pub fn stats(&self) -> LiveStreamStats {
        self.inner.stats()
    }
}

/// Spawns one persistent 48 kHz [`StereoStream`] backed by a single
/// [`LiveRp2a03Session`] and returns its thread-safe [`LiveRp2a03Handle`].
#[must_use]
pub fn live_rp2a03_stream() -> (LiveRp2a03Handle, StereoStream) {
    let rate = NonZeroU32::new(AUDIO_SAMPLE_RATE).expect("non-zero rate");
    let (inner, stream) = live_stereo_stream(LiveRp2a03Session::new(), LiveStreamConfig::new(rate));
    (LiveRp2a03Handle { inner }, stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kit_audio::verify::{analyze_stereo_pcm, verify_block_size_invariance};

    #[test]
    fn live_session_shares_rp2a03_between_music_and_sfx_deterministically() {
        let mut a = LiveRp2a03Session::new();
        let mut b = LiveRp2a03Session::new();
        for s in [&mut a, &mut b] {
            s.apply(LiveRp2a03Command::PlayMusic(MusicTrack::OnField));
            s.apply(LiveRp2a03Command::PlaySfx(SfxCue::Whistle));
        }
        let mut buf_a = vec![0.0_f32; 4_000 * 2];
        let mut buf_b = vec![0.0_f32; 4_000 * 2];
        a.render_stereo(&mut buf_a);
        b.render_stereo(&mut buf_b);
        assert_eq!(buf_a, buf_b, "RP2A03 synthesis must be deterministic");
        assert!(buf_a.iter().all(|s| s.is_finite()));
        let peak = buf_a.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
        assert!(peak > 0.05 && peak <= 1.0, "unexpected peak={peak}");
        assert_eq!(a.stats().music_starts, 1);
        assert_eq!(a.stats().sfx_triggers, 1);
        assert!(a.stats().nmi_ticks >= 5);
    }

    #[test]
    fn live_session_render_is_invariant_across_nmi_blocks_and_stable_across_callback_blocks() {
        // Multiples of the 800-frame NMI cadence render bit-for-bit identically.
        let reference = verify_block_size_invariance(4_000, &[800, 1_600, 4_000], || {
            let mut session = LiveRp2a03Session::new();
            session.apply(LiveRp2a03Command::PlayMusic(MusicTrack::OnField));
            session.apply(LiveRp2a03Command::PlaySfx(SfxCue::Whistle));
            move |out: &mut [f32]| session.render_stereo(out)
        })
        .expect("LiveRp2a03Session::render_stereo must be bit-identical across NMI multiples");
        let metrics = analyze_stereo_pcm(&reference).expect("stereo frames");
        assert!(metrics.is_audible(1e-3));

        // Arbitrary callback/irregular block sizes split `rp2a03` BLIP blocks
        // across different boundaries, which can differ by at most 1-2 ULPs.
        for block_frames in [1usize, 13, 127, 512, 513] {
            let mut session = LiveRp2a03Session::new();
            session.apply(LiveRp2a03Command::PlayMusic(MusicTrack::OnField));
            session.apply(LiveRp2a03Command::PlaySfx(SfxCue::Whistle));
            let mut actual = vec![0.0_f32; reference.len()];
            for chunk in actual.chunks_mut(block_frames * 2) {
                session.render_stereo(chunk);
            }
            let max_diff = reference
                .iter()
                .zip(actual.iter())
                .map(|(a, b)| (a - b).abs())
                .fold(0.0_f32, f32::max);
            assert!(
                max_diff < 1e-5,
                "block_frames={block_frames}: max_diff={max_diff} exceeded BLEP tolerance"
            );
            assert!(
                analyze_stereo_pcm(&actual)
                    .expect("stereo frames")
                    .is_audible(1e-3)
            );
        }
    }

    #[test]
    fn streaming_handle_drives_live_rp2a03_stream() {
        let (handle, stream) = live_rp2a03_stream();
        assert_eq!(handle.play_music(MusicTrack::Title), Ok(()));
        assert_eq!(handle.play_sfx(SfxCue::Confirm), Ok(()));
        let samples: Vec<f32> = stream.take(3_200).collect();
        assert_eq!(samples.len(), 3_200);
        let metrics = analyze_stereo_pcm(&samples).expect("stereo frames");
        assert!(metrics.is_audible(0.05));
    }
}
