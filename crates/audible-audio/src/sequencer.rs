//! Clean-room 60 Hz NES Ricoh RP2A03 register sequencer for Audible's built-in
//! soundtrack and sound effects.
//!
//! Writes authentic `$4000..=$4017` hardware registers directly into
//! [`rp2a03::Rp2a03`] on every 60 Hz NMI frame tick, sharing the 5 NES APU
//! channels (Pulse 1 lead, Pulse 2 harmony/SFX, Triangle bass, Noise percussion/SFX)
//! with classic NES channel priority ducking.

use audible_core::{MusicTrack, SfxCue};
use rp2a03::Rp2a03;

/// NTSC NES CPU clock divided by 16 (`1_789_773 / 16`) for Pulse/Triangle period calculation.
const PULSE_CLOCK: f64 = 1_789_773.0 / 16.0;

/// Converts a MIDI note number (`36..=96`, where `69 == A4 == 440 Hz`) to an
/// 11-bit RP2A03 Pulse timer period.
#[must_use]
fn midi_to_pulse_period(midi: u8) -> u16 {
    let freq = 440.0 * 2.0_f64.powf((f64::from(midi) - 69.0) / 12.0);
    let raw = (PULSE_CLOCK / freq - 1.0).round();
    (raw.clamp(8.0, 2047.0)) as u16
}

/// Converts a MIDI note number to an 11-bit RP2A03 Triangle timer period
/// (Triangle runs one octave below Pulse for the same period register).
#[must_use]
fn midi_to_triangle_period(midi: u8) -> u16 {
    let freq = 440.0 * 2.0_f64.powf((f64::from(midi) - 69.0) / 12.0);
    let raw = ((PULSE_CLOCK * 0.5) / freq - 1.0).round();
    (raw.clamp(2.0, 2047.0)) as u16
}

#[derive(Debug, Clone, Copy)]
struct Step {
    /// Lead melody MIDI note (`0` = rest).
    lead: u8,
    /// Harmony / counter-melody MIDI note (`0` = rest).
    harmony: u8,
    /// Triangle bass MIDI note (`0` = rest).
    bass: u8,
    /// Percussion hit: `0` = none, `1` = hi-hat, `2` = snare, `3` = kick-like tom.
    drum: u8,
}

const fn s(lead: u8, harmony: u8, bass: u8, drum: u8) -> Step {
    Step {
        lead,
        harmony,
        bass,
        drum,
    }
}

struct TrackPattern {
    frames_per_step: u16,
    looping: bool,
    lead_duty: u8,
    harmony_duty: u8,
    steps: &'static [Step],
}

// Original MIT 8-bit football chiptune compositions (32-step A/B phrases, composed fresh for Audible).
const TITLE_STEPS: &[Step] = &[
    // Phrase A: heroic brass-like stadium fanfare in C major
    s(72, 64, 48, 3),
    s(72, 67, 48, 1),
    s(76, 67, 55, 2),
    s(79, 72, 55, 1),
    s(84, 76, 60, 3),
    s(84, 76, 60, 1),
    s(83, 74, 55, 2),
    s(79, 71, 55, 1),
    s(81, 72, 53, 3),
    s(81, 72, 53, 1),
    s(79, 71, 55, 2),
    s(76, 67, 52, 1),
    s(74, 65, 50, 3),
    s(76, 67, 50, 1),
    s(79, 71, 55, 2),
    s(79, 67, 55, 2),
    // Phrase B: soaring stadium lift & turnaround
    s(84, 76, 60, 3),
    s(83, 74, 59, 1),
    s(81, 72, 57, 2),
    s(79, 71, 55, 1),
    s(81, 72, 53, 3),
    s(84, 76, 53, 1),
    s(83, 74, 55, 2),
    s(79, 71, 55, 1),
    s(76, 67, 52, 3),
    s(79, 72, 52, 1),
    s(81, 72, 53, 2),
    s(83, 74, 55, 1),
    s(84, 76, 60, 3),
    s(79, 72, 55, 2),
    s(84, 76, 60, 2),
    s(0, 72, 55, 1),
];

const MENU_STEPS: &[Step] = &[
    // Phrase A: bouncy funk-rock NES menu groove in A minor / C major
    s(69, 60, 45, 3),
    s(0, 64, 45, 1),
    s(72, 64, 48, 2),
    s(76, 69, 48, 1),
    s(74, 65, 50, 3),
    s(72, 65, 50, 1),
    s(69, 64, 45, 2),
    s(67, 62, 43, 1),
    s(69, 60, 45, 3),
    s(72, 64, 45, 1),
    s(76, 67, 52, 2),
    s(79, 72, 52, 1),
    s(76, 69, 50, 3),
    s(74, 65, 50, 1),
    s(72, 64, 48, 2),
    s(0, 62, 43, 2),
    // Phrase B: syncopated upper response
    s(76, 69, 45, 3),
    s(79, 72, 45, 1),
    s(81, 72, 48, 2),
    s(79, 71, 48, 1),
    s(76, 69, 50, 3),
    s(74, 65, 50, 1),
    s(72, 64, 48, 2),
    s(74, 65, 43, 1),
    s(76, 67, 52, 3),
    s(0, 67, 52, 1),
    s(74, 65, 50, 2),
    s(72, 64, 48, 1),
    s(69, 60, 45, 3),
    s(71, 64, 47, 1),
    s(72, 64, 48, 2),
    s(74, 67, 43, 2),
];

const PLAY_CALL_STEPS: &[Step] = &[
    // Tense rhythmic huddle ostinato with walking triangle bass
    s(64, 57, 45, 3),
    s(0, 57, 45, 1),
    s(67, 60, 48, 2),
    s(0, 60, 48, 1),
    s(69, 62, 50, 3),
    s(67, 60, 50, 1),
    s(64, 57, 48, 2),
    s(62, 55, 45, 1),
    s(64, 57, 45, 3),
    s(0, 57, 45, 1),
    s(69, 62, 50, 2),
    s(71, 64, 52, 1),
    s(72, 64, 52, 3),
    s(71, 64, 50, 1),
    s(69, 62, 48, 2),
    s(67, 60, 43, 2),
];

const ON_FIELD_STEPS: &[Step] = &[
    // Phrase A: high-tempo arcade football drive in E minor / G major
    s(76, 67, 52, 3),
    s(76, 67, 52, 1),
    s(79, 71, 55, 2),
    s(81, 72, 57, 1),
    s(79, 71, 55, 3),
    s(76, 67, 52, 1),
    s(74, 65, 50, 2),
    s(76, 67, 52, 1),
    s(79, 71, 55, 3),
    s(79, 71, 55, 1),
    s(83, 74, 59, 2),
    s(84, 76, 60, 1),
    s(83, 74, 59, 3),
    s(79, 71, 55, 1),
    s(76, 67, 52, 2),
    s(74, 65, 50, 2),
    // Phrase B: breakaway sprint climax
    s(88, 79, 64, 3),
    s(86, 79, 62, 1),
    s(84, 76, 60, 2),
    s(83, 74, 59, 1),
    s(81, 72, 57, 3),
    s(83, 74, 57, 1),
    s(84, 76, 60, 2),
    s(83, 74, 59, 1),
    s(79, 71, 55, 3),
    s(81, 72, 55, 1),
    s(83, 74, 59, 2),
    s(79, 71, 55, 1),
    s(76, 67, 52, 3),
    s(79, 71, 55, 2),
    s(76, 67, 52, 2),
    s(74, 66, 50, 2),
];

const TOUCHDOWN_STEPS: &[Step] = &[
    s(72, 64, 48, 3),
    s(76, 67, 52, 1),
    s(79, 72, 55, 2),
    s(84, 76, 60, 3),
    s(84, 76, 60, 1),
    s(83, 74, 59, 2),
    s(84, 76, 60, 3),
    s(86, 79, 62, 2),
    s(88, 79, 64, 3),
    s(88, 79, 64, 1),
    s(88, 84, 60, 2),
    s(91, 84, 60, 3),
    s(91, 84, 60, 1),
    s(0, 0, 0, 0),
];

const TURNOVER_STEPS: &[Step] = &[
    s(71, 65, 47, 2),
    s(69, 63, 45, 2),
    s(67, 61, 43, 2),
    s(65, 59, 41, 3),
    s(63, 57, 39, 3),
    s(62, 56, 38, 3),
    s(0, 0, 0, 0),
];

const HALFTIME_STEPS: &[Step] = &[
    // Upbeat marching-band halftime brass cadence in D major
    s(74, 66, 50, 3),
    s(78, 69, 50, 1),
    s(81, 74, 57, 2),
    s(78, 69, 57, 1),
    s(79, 71, 55, 3),
    s(76, 67, 55, 1),
    s(74, 66, 50, 2),
    s(73, 64, 49, 1),
    s(74, 66, 50, 3),
    s(81, 74, 50, 1),
    s(83, 74, 59, 2),
    s(81, 73, 57, 1),
    s(79, 71, 55, 3),
    s(78, 69, 54, 1),
    s(76, 67, 52, 2),
    s(73, 64, 49, 2),
];

const POSTGAME_STEPS: &[Step] = &[
    // Triumphant broadcast highlights recap theme in C major
    s(72, 64, 48, 3),
    s(76, 67, 48, 1),
    s(79, 72, 55, 2),
    s(81, 72, 53, 1),
    s(79, 71, 55, 3),
    s(76, 67, 52, 1),
    s(74, 65, 50, 2),
    s(72, 64, 48, 1),
    s(76, 67, 52, 3),
    s(79, 72, 55, 1),
    s(84, 76, 60, 2),
    s(83, 74, 59, 1),
    s(81, 72, 57, 3),
    s(79, 71, 55, 1),
    s(74, 65, 50, 2),
    s(72, 64, 48, 3),
];

const fn pattern_for(track: MusicTrack) -> TrackPattern {
    match track {
        MusicTrack::Title => TrackPattern {
            frames_per_step: 9,
            looping: true,
            lead_duty: 2,    // 50%
            harmony_duty: 1, // 25%
            steps: TITLE_STEPS,
        },
        MusicTrack::Menu => TrackPattern {
            frames_per_step: 10,
            looping: true,
            lead_duty: 1,
            harmony_duty: 2,
            steps: MENU_STEPS,
        },
        MusicTrack::PlayCall => TrackPattern {
            frames_per_step: 8,
            looping: true,
            lead_duty: 0, // 12.5% tense staccato
            harmony_duty: 1,
            steps: PLAY_CALL_STEPS,
        },
        MusicTrack::OnField => TrackPattern {
            frames_per_step: 7,
            looping: true,
            lead_duty: 2,
            harmony_duty: 1,
            steps: ON_FIELD_STEPS,
        },
        MusicTrack::Touchdown => TrackPattern {
            frames_per_step: 7,
            looping: false,
            lead_duty: 2,
            harmony_duty: 2,
            steps: TOUCHDOWN_STEPS,
        },
        MusicTrack::Turnover => TrackPattern {
            frames_per_step: 8,
            looping: false,
            lead_duty: 0,
            harmony_duty: 1,
            steps: TURNOVER_STEPS,
        },
        MusicTrack::Halftime => TrackPattern {
            frames_per_step: 9,
            looping: true,
            lead_duty: 2,
            harmony_duty: 1,
            steps: HALFTIME_STEPS,
        },
        MusicTrack::PostGame => TrackPattern {
            frames_per_step: 11,
            looping: true,
            lead_duty: 2,
            harmony_duty: 1,
            steps: POSTGAME_STEPS,
        },
    }
}

#[derive(Debug, Clone, Copy)]
struct ActiveSfx {
    cue: SfxCue,
    frame: u16,
    duration: u16,
}

impl ActiveSfx {
    const fn new(cue: SfxCue) -> Self {
        let duration = match cue {
            SfxCue::CursorMove => 4,
            SfxCue::Confirm => 10,
            SfxCue::Cancel => 12,
            SfxCue::Whistle => 24,
            SfxCue::Hike => 8,
            SfxCue::PassThrow => 12,
            SfxCue::Catch => 9,
            SfxCue::Incomplete => 10,
            SfxCue::Tackle => 14,
            SfxCue::BreakTackle => 10,
            SfxCue::FirstDown => 18,
            SfxCue::Kick => 12,
            SfxCue::CrowdCheer => 30,
            SfxCue::QuarterEnd => 34,
        };
        Self {
            cue,
            frame: 0,
            duration,
        }
    }

    const fn uses_pulse2(self) -> bool {
        matches!(
            self.cue,
            SfxCue::CursorMove
                | SfxCue::Confirm
                | SfxCue::Cancel
                | SfxCue::Whistle
                | SfxCue::Hike
                | SfxCue::PassThrow
                | SfxCue::Catch
                | SfxCue::BreakTackle
                | SfxCue::FirstDown
                | SfxCue::QuarterEnd
        )
    }

    const fn uses_noise(self) -> bool {
        matches!(
            self.cue,
            SfxCue::Hike
                | SfxCue::PassThrow
                | SfxCue::Incomplete
                | SfxCue::Tackle
                | SfxCue::Kick
                | SfxCue::CrowdCheer
        )
    }
}

/// 60 Hz clean-room NES register sequencer driving one [`Rp2a03`].
#[derive(Debug, Clone)]
pub struct NesSequencer {
    active_track: Option<MusicTrack>,
    step_index: usize,
    step_frame: u16,
    music_gain: f32,
    sfx_gain: f32,
    active_sfx: Option<ActiveSfx>,
    initialized: bool,
}

impl Default for NesSequencer {
    fn default() -> Self {
        Self::new()
    }
}

impl NesSequencer {
    /// Creates an idle sequencer ready to drive an [`Rp2a03`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            active_track: None,
            step_index: 0,
            step_frame: 0,
            music_gain: 0.8,
            sfx_gain: 0.9,
            active_sfx: None,
            initialized: false,
        }
    }

    /// Starts or switches to `track`, resetting step timing.
    pub fn play_music(&mut self, track: MusicTrack, apu: &mut Rp2a03) {
        self.ensure_apu_enabled(apu);
        self.active_track = Some(track);
        self.step_index = 0;
        self.step_frame = 0;
    }

    /// Stops active music playback while leaving SFX capability active.
    pub fn stop_music(&mut self, apu: &mut Rp2a03) {
        self.active_track = None;
        self.step_index = 0;
        self.step_frame = 0;
        silence_music_channels(apu, self.active_sfx);
    }

    /// Triggers a one-shot hardware SFX cue on Pulse 2 / Noise.
    pub fn trigger_sfx(&mut self, cue: SfxCue, apu: &mut Rp2a03) {
        self.ensure_apu_enabled(apu);
        self.active_sfx = Some(ActiveSfx::new(cue));
    }

    /// Updates relative music and SFX mix gains (`0.0..=1.0`), mapped to NES 4-bit envelopes.
    pub fn set_gains(&mut self, music_gain: f32, sfx_gain: f32) {
        self.music_gain = music_gain.clamp(0.0, 1.0);
        self.sfx_gain = sfx_gain.clamp(0.0, 1.0);
    }

    /// Resets music and SFX state.
    pub fn reset(&mut self, apu: &mut Rp2a03) {
        self.active_track = None;
        self.step_index = 0;
        self.step_frame = 0;
        self.active_sfx = None;
        self.initialized = false;
        apu.reset();
    }

    /// Returns whether either music or SFX is currently active.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active_track.is_some() || self.active_sfx.is_some()
    }

    fn ensure_apu_enabled(&mut self, apu: &mut Rp2a03) {
        if !self.initialized {
            // Enable Pulse 1, Pulse 2, Triangle, Noise ($4015 = $0F), 4-step frame counter IRQ inhibited.
            apu.write_register(0x4017, 0x40);
            apu.write_register(0x4015, 0x0F);
            self.initialized = true;
        }
    }

    /// Advances the sequencer by one 60 Hz NES NMI frame and writes updated
    /// `$4000..=$4015` registers directly into `apu`.
    pub fn tick_60hz(&mut self, apu: &mut Rp2a03) {
        if !self.is_active() {
            return;
        }
        self.ensure_apu_enabled(apu);

        let sfx_locks_p2 = self.active_sfx.is_some_and(ActiveSfx::uses_pulse2);
        let sfx_locks_noise = self.active_sfx.is_some_and(ActiveSfx::uses_noise);

        // 1. Music channels (Pulse 1, Triangle, and Pulse 2 / Noise when not ducked by SFX).
        if let Some(track) = self.active_track {
            let pat = pattern_for(track);
            if self.step_index < pat.steps.len() {
                let step = pat.steps[self.step_index];
                let frame = self.step_frame;
                self.apply_music_frame(apu, &pat, step, frame, sfx_locks_p2, sfx_locks_noise);

                self.step_frame += 1;
                if self.step_frame >= pat.frames_per_step {
                    self.step_frame = 0;
                    self.step_index += 1;
                    if self.step_index >= pat.steps.len() {
                        if pat.looping {
                            self.step_index = 0;
                        } else {
                            self.active_track = None;
                            silence_music_channels(apu, self.active_sfx);
                        }
                    }
                }
            }
        }

        // 2. Active SFX (higher priority on Pulse 2 & Noise, authentic NES hardware style).
        if let Some(mut sfx) = self.active_sfx {
            self.apply_sfx_frame(apu, sfx);
            sfx.frame += 1;
            if sfx.frame >= sfx.duration {
                if sfx.uses_pulse2() {
                    apu.write_register(0x4004, 0x30);
                }
                if sfx.uses_noise() {
                    apu.write_register(0x400C, 0x30);
                }
                self.active_sfx = None;
            } else {
                self.active_sfx = Some(sfx);
            }
        }
    }

    fn apply_music_frame(
        &self,
        apu: &mut Rp2a03,
        pat: &TrackPattern,
        step: Step,
        frame: u16,
        sfx_locks_p2: bool,
        sfx_locks_noise: bool,
    ) {
        let base_vol = ((self.music_gain * 11.0).round() as u8).min(15);
        let decay = (frame / 2).min(6) as u8;

        // Pulse 1 (Lead with subtle NES vibrato on sustained notes)
        if step.lead > 0 && base_vol > 0 {
            let vol = base_vol.saturating_sub(decay).max(2);
            apu.write_register(0x4000, (pat.lead_duty << 6) | 0x30 | vol);
            let period = midi_to_pulse_period(step.lead);
            if frame == 0 {
                apu.write_register(0x4001, 0x08);
                apu.write_register(0x4002, (period & 0xFF) as u8);
                apu.write_register(0x4003, ((period >> 8) as u8 & 0x07) | 0xF8);
            } else if frame >= 4 {
                // Gentle ±1 period vibrato via timer-low only (avoids phase reset click!)
                let vib = if (frame / 2).is_multiple_of(2) { 1 } else { 0 };
                let modulated = (period & 0xFF).saturating_add(vib).min(0xFF);
                apu.write_register(0x4002, modulated as u8);
            }
        } else {
            apu.write_register(0x4000, 0x30);
        }

        // Pulse 2 (Harmony, unless ducked by SFX)
        if !sfx_locks_p2 {
            let h_base = ((self.music_gain * 8.0).round() as u8).min(15);
            if step.harmony > 0 && h_base > 0 {
                let vol = h_base.saturating_sub(decay).max(1);
                apu.write_register(0x4004, (pat.harmony_duty << 6) | 0x30 | vol);
                if frame == 0 {
                    let period = midi_to_pulse_period(step.harmony);
                    apu.write_register(0x4005, 0x08);
                    apu.write_register(0x4006, (period & 0xFF) as u8);
                    apu.write_register(0x4007, ((period >> 8) as u8 & 0x07) | 0xF8);
                }
            } else {
                apu.write_register(0x4004, 0x30);
            }
        }

        // Triangle (Bass)
        if step.bass > 0 && self.music_gain > 0.01 {
            if frame == 0 {
                let period = midi_to_triangle_period(step.bass);
                apu.write_register(0x4008, 0xFF);
                apu.write_register(0x400A, (period & 0xFF) as u8);
                apu.write_register(0x400B, ((period >> 8) as u8 & 0x07) | 0xF8);
            } else if frame + 1 >= pat.frames_per_step {
                apu.write_register(0x4008, 0x80);
            }
        } else {
            apu.write_register(0x4008, 0x80);
        }

        // Noise (Percussion, unless ducked by SFX)
        if !sfx_locks_noise {
            let n_base = ((self.music_gain * 7.0).round() as u8).min(15);
            if step.drum > 0 && n_base > 0 && frame < 3 {
                let (period_reg, vol) = match step.drum {
                    1 => (0x02, n_base.saturating_sub(frame as u8 * 3)),
                    2 => (0x06, n_base.saturating_sub(frame as u8 * 2)),
                    _ => (0x0B, n_base.saturating_sub(frame as u8 * 2)),
                };
                apu.write_register(0x400C, 0x30 | vol);
                if frame == 0 {
                    apu.write_register(0x400E, period_reg);
                    apu.write_register(0x400F, 0xF8);
                }
            } else {
                apu.write_register(0x400C, 0x30);
            }
        }
    }

    fn apply_sfx_frame(&self, apu: &mut Rp2a03, sfx: ActiveSfx) {
        let peak = ((self.sfx_gain * 14.0).round() as u8).min(15);
        if peak == 0 {
            return;
        }
        let f = sfx.frame;
        let write_p2 = |apu: &mut Rp2a03, duty: u8, vol: u8, period: u16, reload: bool| {
            apu.write_register(0x4004, (duty << 6) | 0x30 | (vol & 0x0F));
            apu.write_register(0x4005, 0x08);
            apu.write_register(0x4006, (period & 0xFF) as u8);
            if reload {
                apu.write_register(0x4007, ((period >> 8) as u8 & 0x07) | 0xF8);
            }
        };
        let write_noise = |apu: &mut Rp2a03, vol: u8, mode_period: u8, reload: bool| {
            apu.write_register(0x400C, 0x30 | (vol & 0x0F));
            apu.write_register(0x400E, mode_period);
            if reload {
                apu.write_register(0x400F, 0xF8);
            }
        };

        match sfx.cue {
            SfxCue::CursorMove => {
                let p = if f < 2 { 0x00B0 } else { 0x0088 };
                write_p2(apu, 1, peak.saturating_sub(f as u8 * 2), p, f == 0);
            }
            SfxCue::Confirm => {
                let note = match f {
                    0..=2 => 76,
                    3..=5 => 81,
                    _ => 88,
                };
                write_p2(
                    apu,
                    2,
                    peak.saturating_sub((f / 2) as u8),
                    midi_to_pulse_period(note),
                    f == 0 || f == 3 || f == 6,
                );
            }
            SfxCue::Cancel => {
                let p = 0x0240 + f * 24;
                write_p2(apu, 0, peak.saturating_sub((f / 2) as u8), p, f == 0);
            }
            SfxCue::Whistle => {
                // Classic NES referee pea-whistle trill on Pulse 2.
                let trill = if (f / 2).is_multiple_of(2) {
                    0x0046
                } else {
                    0x0052
                };
                let env = if f > 18 {
                    peak.saturating_sub((f - 18) as u8 * 2)
                } else {
                    peak
                };
                write_p2(apu, 2, env, trill, f == 0);
            }
            SfxCue::Hike => {
                let p = 0x0190u16.saturating_sub(f * 14);
                write_p2(apu, 0, peak.saturating_sub(f as u8), p, f == 0);
                write_noise(apu, peak.saturating_sub(f as u8 * 2), 0x05, f == 0);
            }
            SfxCue::PassThrow => {
                let p = 0x0120u16.saturating_sub(f * 9);
                write_p2(apu, 1, peak.saturating_sub(f as u8), p, f == 0);
                write_noise(apu, (peak / 2).saturating_sub((f / 2) as u8), 0x03, f == 0);
            }
            SfxCue::Catch => {
                let note = if f < 4 { 79 } else { 84 };
                write_p2(
                    apu,
                    2,
                    peak.saturating_sub((f / 2) as u8),
                    midi_to_pulse_period(note),
                    f == 0 || f == 4,
                );
            }
            SfxCue::Incomplete => {
                write_noise(apu, peak.saturating_sub(f as u8), 0x0A, f == 0);
            }
            SfxCue::Tackle => {
                let period = (0x08 + (f / 3) as u8).min(0x0F);
                write_noise(apu, peak.saturating_sub(f as u8), period, f == 0);
            }
            SfxCue::BreakTackle => {
                let p = 0x0160u16.saturating_sub(f * 16);
                write_p2(apu, 2, peak.saturating_sub(f as u8), p, f == 0);
            }
            SfxCue::FirstDown => {
                let note = match f {
                    0..=3 => 72,
                    4..=7 => 76,
                    8..=11 => 79,
                    _ => 84,
                };
                write_p2(
                    apu,
                    2,
                    peak.saturating_sub((f / 4) as u8),
                    midi_to_pulse_period(note),
                    f.is_multiple_of(4),
                );
            }
            SfxCue::Kick => {
                let period = (0x0A + (f / 4) as u8).min(0x0F);
                write_noise(apu, peak.saturating_sub(f as u8), period, f == 0);
            }
            SfxCue::CrowdCheer => {
                let env = if f < 6 {
                    (peak * (f as u8 + 1)) / 6
                } else {
                    peak.saturating_sub(((f - 6) / 2) as u8)
                };
                write_noise(apu, env.max(1), 0x07, f == 0);
            }
            SfxCue::QuarterEnd => {
                let p = if (f / 4).is_multiple_of(2) {
                    0x01D0
                } else {
                    0x01D8
                };
                let env = if f > 24 {
                    peak.saturating_sub((f - 24) as u8)
                } else {
                    peak
                };
                write_p2(apu, 0, env, p, f == 0);
            }
        }
    }
}

fn silence_music_channels(apu: &mut Rp2a03, active_sfx: Option<ActiveSfx>) {
    apu.write_register(0x4000, 0x30);
    apu.write_register(0x4008, 0x80);
    if !active_sfx.is_some_and(ActiveSfx::uses_pulse2) {
        apu.write_register(0x4004, 0x30);
    }
    if !active_sfx.is_some_and(ActiveSfx::uses_noise) {
        apu.write_register(0x400C, 0x30);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apu::NesApu;

    #[test]
    fn every_music_track_and_sfx_synthesizes_clean_audible_rp2a03_output() {
        for track in MusicTrack::ALL {
            let mut apu = NesApu::new();
            let mut seq = NesSequencer::new();
            seq.play_music(track, apu.inner_mut());
            let mut peak = 0.0_f32;
            let mut chunk = vec![0.0_f32; 800 * 2]; // 1/60s @ 48kHz
            for _ in 0..12 {
                seq.tick_60hz(apu.inner_mut());
                apu.render_stereo(&mut chunk);
                assert!(chunk.iter().all(|s| s.is_finite()));
                for &s in &chunk {
                    peak = peak.max(s.abs());
                }
            }
            assert!(
                peak > 0.03 && peak <= 1.0,
                "track {track:?} peak={peak} out of range"
            );
        }

        for cue in SfxCue::ALL {
            let mut apu = NesApu::new();
            let mut seq = NesSequencer::new();
            seq.trigger_sfx(cue, apu.inner_mut());
            let mut peak = 0.0_f32;
            let mut chunk = vec![0.0_f32; 800 * 2];
            for _ in 0..6 {
                seq.tick_60hz(apu.inner_mut());
                apu.render_stereo(&mut chunk);
                assert!(chunk.iter().all(|s| s.is_finite()));
                for &s in &chunk {
                    peak = peak.max(s.abs());
                }
            }
            assert!(
                peak > 0.01 && peak <= 1.0,
                "sfx {cue:?} peak={peak} out of range"
            );
        }
    }
}
