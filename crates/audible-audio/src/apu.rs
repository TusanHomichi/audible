//! Thin adapter binding Audible's NES audio pipeline onto the shared clean-room
//! [`rp2a03`] crate (`Rp2a03`, `NsfPlayer`, `NsfFile`, `Region::Ntsc`,
//! `OutputFilter::NesAnalog`, `ResampleMode::BandLimited`).

use std::fmt;
use std::io;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;

use kit_audio::{DecodedPcm, StereoStream};
use rp2a03::{NsfError, NsfFile, NsfPlayer, OutputFilter, Region, ResampleMode, Rp2a03};

/// Error returned when starting a streaming `.nsf` / `.nsfe` playback worker.
#[derive(Debug)]
pub enum NsfStreamError {
    /// Header validation or parsing of the `.nsf` / `.nsfe` image failed.
    Nsf(NsfError),
    /// Spawning the synthesis worker thread failed.
    Spawn(io::Error),
}

impl fmt::Display for NsfStreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nsf(err) => err.fmt(f),
            Self::Spawn(err) => write!(f, "failed to spawn audible-nsf worker thread: {err}"),
        }
    }
}

impl std::error::Error for NsfStreamError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Nsf(err) => Some(err),
            Self::Spawn(err) => Some(err),
        }
    }
}

impl From<NsfError> for NsfStreamError {
    fn from(err: NsfError) -> Self {
        Self::Nsf(err)
    }
}

impl From<io::Error> for NsfStreamError {
    fn from(err: io::Error) -> Self {
        Self::Spawn(err)
    }
}

/// Standard host output sample rate (48 kHz stereo) used across Audible's RP2A03 streams.
pub const AUDIO_SAMPLE_RATE: u32 = 48_000;

/// Thin wrapper around [`rp2a03::Rp2a03`] configured for NTSC NES 1:1 hardware synthesis.
#[derive(Debug, Clone)]
pub struct NesApu {
    inner: Rp2a03,
}

impl Default for NesApu {
    fn default() -> Self {
        Self::new()
    }
}

impl NesApu {
    /// Creates an NTSC Ricoh RP2A03 APU with polyphase BLEP resampling and
    /// authentic NES hardware analog filtering (`OutputFilter::NesAnalog`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Rp2a03::new(Region::Ntsc)
                .with_resample_mode(ResampleMode::BandLimited)
                .with_output_filter(OutputFilter::NesAnalog),
        }
    }

    /// Selects the hardware analog output filter stage.
    pub fn set_output_filter(&mut self, filter: OutputFilter) {
        self.inner.set_output_filter(filter);
    }

    /// Sets the 5-channel mute mask (`bits 0..=4`: Pulse 1, Pulse 2, Triangle, Noise, DMC).
    pub fn set_mute_mask(&mut self, mask: u8) {
        self.inner.set_mute_mask(mask);
    }

    /// Resets the RP2A03 APU, resampler, and analog filter.
    pub fn reset(&mut self) {
        self.inner.reset();
    }

    /// Writes a core RP2A03 APU register (`$4000..=$4017`).
    pub fn write_register(&mut self, addr: u16, val: u8) {
        self.inner.write_register(addr, val);
    }

    /// Read-only access to the underlying [`Rp2a03`] chip.
    #[must_use]
    pub fn inner(&self) -> &Rp2a03 {
        &self.inner
    }

    /// Mutable access to the underlying [`Rp2a03`] chip.
    pub fn inner_mut(&mut self) -> &mut Rp2a03 {
        &mut self.inner
    }

    /// Renders stereo interleaved `f32` samples at [`AUDIO_SAMPLE_RATE`] (`48 kHz`).
    pub fn render_stereo(&mut self, interleaved_out: &mut [f32]) {
        self.render_stereo_at_rate(AUDIO_SAMPLE_RATE, interleaved_out);
    }

    /// Renders stereo interleaved `f32` samples at `sample_rate_hz`.
    pub fn render_stereo_at_rate(&mut self, sample_rate_hz: u32, interleaved_out: &mut [f32]) {
        let frames = interleaved_out.len() / 2;
        const CHUNK_FRAMES: usize = 256;
        let mut chunk = [[0.0_f32; 2]; CHUNK_FRAMES];
        let mut offset = 0usize;
        while offset < frames {
            let take = (frames - offset).min(CHUNK_FRAMES);
            self.inner
                .render_stereo_f32(sample_rate_hz, &mut chunk[..take]);
            for (i, &[l, r]) in chunk[..take].iter().enumerate() {
                let idx = (offset + i) * 2;
                interleaved_out[idx] = l;
                interleaved_out[idx + 1] = r;
            }
            offset += take;
        }
        if !interleaved_out.len().is_multiple_of(2)
            && let Some(last) = interleaved_out.last_mut()
        {
            *last = 0.0;
        }
    }
}

/// Returns a continuous silent stereo stream at [`AUDIO_SAMPLE_RATE`].
#[must_use]
pub fn silent_nes_stream() -> StereoStream {
    StereoStream::silent(NonZeroU32::new(AUDIO_SAMPLE_RATE).expect("non-zero rate"))
}

/// Renders a bounded number of stereo frames from an `.nsf` or `.nsfe` soundtrack
/// into a [`DecodedPcm`] buffer at [`AUDIO_SAMPLE_RATE`].
///
/// # Errors
///
/// Returns [`NsfError`] if `nsf_bytes` is malformed.
pub fn render_nsf_pcm(
    nsf_bytes: &[u8],
    song: Option<u8>,
    filter: OutputFilter,
    frames: usize,
) -> Result<DecodedPcm, NsfError> {
    let mut player = NsfPlayer::from_bytes(nsf_bytes)?;
    player.apu_mut().set_output_filter(filter);
    if let Some(one_based) = song {
        player.select_track(one_based.saturating_sub(1));
    }
    let mut chunk = [[0.0_f32; 2]; 256];
    let mut interleaved = Vec::with_capacity(frames * 2);
    let mut rem = frames;
    while rem > 0 {
        let take = rem.min(chunk.len());
        player.render_stereo_f32(AUDIO_SAMPLE_RATE, &mut chunk[..take]);
        for &[l, r] in &chunk[..take] {
            interleaved.push(l);
            interleaved.push(r);
        }
        rem -= take;
    }
    Ok(DecodedPcm::new(2, AUDIO_SAMPLE_RATE, interleaved)
        .expect("RP2A03 emits complete finite stereo frames"))
}

/// Starts a continuous, leak-free 48 kHz [`StereoStream`] rendering an `.nsf` or
/// `.nsfe` image via [`rp2a03::NsfPlayer`].
///
/// A lightweight worker thread owns `nsf_bytes` on its stack so `NsfPlayer` can
/// borrow it safely with zero `unsafe` code, reusing a fixed pool of stereo
/// sample buffers to avoid per-block heap allocation churn. Dropping the stream
/// closes the bounded channels and exits the worker immediately.
///
/// # Errors
///
/// Returns [`NsfStreamError::Nsf`] if `nsf_bytes` fails header validation, or
/// [`NsfStreamError::Spawn`] if spawning the synthesis worker thread fails.
pub fn nsf_stream(
    nsf_bytes: Arc<[u8]>,
    song: Option<u8>,
    filter: OutputFilter,
) -> Result<StereoStream, NsfStreamError> {
    // Validate synchronously before spawning the worker.
    let parsed = NsfFile::parse(&nsf_bytes)?;
    let track_idx = song
        .unwrap_or(parsed.starting_song)
        .saturating_sub(1)
        .min(parsed.total_songs.saturating_sub(1));

    const BLOCK_FRAMES: usize = 512;
    const BLOCK_SAMPLES: usize = BLOCK_FRAMES * 2;
    const POOL_SIZE: usize = 4;

    let (full_tx, full_rx) = mpsc::sync_channel::<Vec<f32>>(POOL_SIZE);
    let (free_tx, free_rx) = mpsc::sync_channel::<Vec<f32>>(POOL_SIZE);
    for _ in 0..POOL_SIZE {
        let _ = free_tx.send(vec![0.0_f32; BLOCK_SAMPLES]);
    }

    thread::Builder::new()
        .name("audible-nsf".to_owned())
        .spawn(move || {
            let Ok(mut player) = NsfPlayer::from_bytes(&nsf_bytes) else {
                return;
            };
            player.apu_mut().set_output_filter(filter);
            player.select_track(track_idx);
            let mut scratch = [[0.0_f32; 2]; BLOCK_FRAMES];
            while let Ok(mut block) = free_rx.recv() {
                player.render_stereo_f32(AUDIO_SAMPLE_RATE, &mut scratch);
                block.clear();
                for &[l, r] in &scratch {
                    block.push(l);
                    block.push(r);
                }
                if full_tx.send(block).is_err() {
                    break;
                }
            }
        })?;

    let mut pending: Option<Vec<f32>> = None;
    let mut cursor = 0usize;
    Ok(StereoStream::new(
        NonZeroU32::new(AUDIO_SAMPLE_RATE).expect("non-zero rate"),
        move |out| {
            let mut written = 0usize;
            while written < out.len() {
                if pending.as_ref().is_none_or(|buf| cursor >= buf.len()) {
                    if let Some(old) = pending.take() {
                        let _ = free_tx.send(old);
                    }
                    match full_rx.recv() {
                        Ok(block) => {
                            pending = Some(block);
                            cursor = 0;
                        }
                        Err(_) => {
                            out[written..].fill(0.0);
                            break;
                        }
                    }
                }
                if let Some(buf) = pending.as_deref() {
                    let avail = buf.len() - cursor;
                    let need = out.len() - written;
                    let take = avail.min(need);
                    out[written..written + take].copy_from_slice(&buf[cursor..cursor + take]);
                    cursor += take;
                    written += take;
                }
            }
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a minimal clean-room 128-byte-header `.nsf` whose INIT enables
    /// Pulse 1 at ~440 Hz and whose PLAY is a bare `RTS`.
    fn synthetic_nsf() -> Vec<u8> {
        let mut nsf = vec![0u8; 128 + 32];
        nsf[0..5].copy_from_slice(b"NESM\x1A");
        nsf[5] = 1; // version
        nsf[6] = 1; // total songs
        nsf[7] = 1; // starting song
        nsf[8..10].copy_from_slice(&0x8000u16.to_le_bytes()); // load
        nsf[10..12].copy_from_slice(&0x8000u16.to_le_bytes()); // init
        nsf[12..14].copy_from_slice(&0x8018u16.to_le_bytes()); // play
        nsf[0x6E..0x70].copy_from_slice(&16_639u16.to_le_bytes()); // NTSC speed

        // INIT @ $8000: LDA #$01; STA $4015; LDA #$BF; STA $4000; LDA #$FD; STA $4002; LDA #$00; STA $4003; RTS
        let init: &[u8] = &[
            0xA9, 0x01, 0x8D, 0x15, 0x40, 0xA9, 0xBF, 0x8D, 0x00, 0x40, 0xA9, 0xFD, 0x8D, 0x02,
            0x40, 0xA9, 0x00, 0x8D, 0x03, 0x40, 0x60,
        ];
        nsf[128..128 + init.len()].copy_from_slice(init);
        nsf[128 + 0x18] = 0x60; // PLAY @ $8018: RTS
        nsf
    }

    #[test]
    fn nes_apu_synthesizes_audible_stereo_with_nes_analog_filter() {
        let mut apu = NesApu::new();
        apu.write_register(0x4015, 0x01);
        apu.write_register(0x4000, 0xBF);
        apu.write_register(0x4002, 0xFD);
        apu.write_register(0x4003, 0x00);

        let mut buf = vec![0.0_f32; 1024 * 2];
        apu.render_stereo(&mut buf);
        assert!(buf.iter().all(|s| s.is_finite()));
        let peak = buf.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
        assert!(peak > 0.05 && peak <= 1.0, "unexpected peak={peak}");
    }

    #[test]
    fn nsf_pcm_and_stream_render_clean_room_nsf() {
        let raw = synthetic_nsf();
        let pcm = render_nsf_pcm(&raw, Some(1), OutputFilter::NesAnalog, 1024)
            .expect("render synthetic NSF");
        assert_eq!(pcm.channels(), 2);
        assert_eq!(pcm.sample_rate(), AUDIO_SAMPLE_RATE);
        let peak = pcm.samples().iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
        assert!(peak > 0.05, "expected audible NSF output, peak={peak}");

        let stream =
            nsf_stream(raw.into(), Some(1), OutputFilter::NesAnalog).expect("start streaming NSF");
        let samples: Vec<f32> = stream.take(1024).collect();
        assert_eq!(samples.len(), 1024);
        assert!(samples.iter().all(|s| s.is_finite()));
        assert!(samples.iter().any(|&s| s.abs() > 0.05));
    }
}
