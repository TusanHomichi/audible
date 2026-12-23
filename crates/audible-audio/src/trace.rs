//! Clean-room per-frame `$4000..=$4017` RP2A03 APU register write tracer for
//! `.nsf` and `.nsfe` soundtracks.
//!
//! Delegates directly to [`rp2a03::NsfPlayer::select_track_traced`] and
//! [`rp2a03::NsfPlayer::step_play_frame_traced`] so traced runs share the exact
//! NSF/NSFE bus, `$5FF6..=$5FFF` bankswitching, expansion audio, and DMC DMA
//! memory reader used for live playback.

use std::fmt;

use audible_core::ApuWrite;
use rp2a03::{NsfError, NsfFile, NsfPlayer};

/// Maximum 6502 CPU cycles permitted during a single NSF `INIT` call.
pub const MAX_INIT_CYCLES: u32 = 1_000_000;

/// Maximum 6502 CPU cycles permitted during a single NSF `PLAY` frame call.
pub const MAX_PLAY_CYCLES: u32 = 200_000;

/// Error returned by [`NsfRegisterTracer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceError {
    /// Parsing the `.nsf`/`.nsfe` image failed.
    Nsf(NsfError),
    /// NSF `INIT` did not return via `RTS` within [`MAX_INIT_CYCLES`].
    InitBudgetExceeded,
    /// NSF `PLAY` did not return via `RTS` within [`MAX_PLAY_CYCLES`].
    PlayBudgetExceeded,
}

impl fmt::Display for TraceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nsf(err) => err.fmt(f),
            Self::InitBudgetExceeded => {
                write!(
                    f,
                    "NSF INIT exceeded {MAX_INIT_CYCLES} CPU cycles without RTS"
                )
            }
            Self::PlayBudgetExceeded => {
                write!(
                    f,
                    "NSF PLAY exceeded {MAX_PLAY_CYCLES} CPU cycles without RTS"
                )
            }
        }
    }
}

impl std::error::Error for TraceError {}

impl From<NsfError> for TraceError {
    fn from(err: NsfError) -> Self {
        Self::Nsf(err)
    }
}

/// Captured APU register writes and execution metadata for one `INIT` or `PLAY`
/// frame call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NsfFrameTrace {
    /// Ordered RP2A03 register writes (`$4000..=$4013`, `$4015`, `$4017`) made
    /// by the 6502 routine during this call.
    pub writes: Vec<ApuWrite>,
    /// Total 6502 CPU cycles executed before `RTS`.
    pub cycles: u32,
    /// Number of `$5FF6..=$5FFF` NSF bankswitch writes performed during this call.
    pub bank_switches: u32,
}

/// Deterministic frame-by-frame RP2A03 register write tracer for `.nsf` / `.nsfe`
/// soundtracks backed by [`rp2a03::NsfPlayer`].
pub struct NsfRegisterTracer<'a> {
    player: NsfPlayer<'a>,
}

impl<'a> NsfRegisterTracer<'a> {
    /// Parses `bytes` (`.nsf` or `.nsfe`) and prepares a tracer (call
    /// [`Self::select_track`] before stepping `PLAY` frames).
    ///
    /// # Errors
    ///
    /// Returns [`TraceError::Nsf`] if `bytes` fails header validation.
    pub fn from_bytes(bytes: &'a [u8]) -> Result<Self, TraceError> {
        let file = NsfFile::parse(bytes)?;
        Ok(Self::from_file(file))
    }

    /// Creates a tracer from a parsed [`NsfFile`] without executing `INIT`
    /// until [`Self::select_track`] is called.
    #[must_use]
    pub fn from_file(file: NsfFile<'a>) -> Self {
        Self {
            player: NsfPlayer::from_file_uninit(file),
        }
    }

    /// Parsed `.nsf` / `.nsfe` header metadata.
    #[must_use]
    pub const fn file(&self) -> &NsfFile<'a> {
        self.player.file()
    }

    /// Active 0-based track index.
    #[must_use]
    pub const fn current_track(&self) -> u8 {
        self.player.current_track()
    }

    /// Selects and executes `INIT` for 0-based `track` (clamped to
    /// `0..total_songs`), returning all APU register writes emitted during `INIT`.
    ///
    /// # Errors
    ///
    /// Returns [`TraceError::InitBudgetExceeded`] if `INIT` does not return.
    pub fn select_track(&mut self, track: u8) -> Result<NsfFrameTrace, TraceError> {
        let mut writes = Vec::new();
        let stats = self
            .player
            .select_track_traced(track, MAX_INIT_CYCLES, |w| {
                writes.push(ApuWrite {
                    addr: w.addr,
                    value: w.value,
                });
            });
        if !stats.returned {
            return Err(TraceError::InitBudgetExceeded);
        }
        Ok(NsfFrameTrace {
            writes,
            cycles: stats.cycles,
            bank_switches: stats.bank_switches,
        })
    }

    /// Executes one NSF `PLAY` frame, advances the internal RP2A03 APU across
    /// the frame period (including DMC DMA reads), and returns the exact ordered
    /// [`ApuWrite`]s emitted during `PLAY`.
    ///
    /// # Errors
    ///
    /// Returns [`TraceError::PlayBudgetExceeded`] if `PLAY` does not return.
    pub fn step_play_frame(&mut self) -> Result<NsfFrameTrace, TraceError> {
        let mut writes = Vec::new();
        let stats = self.player.step_play_frame_traced(MAX_PLAY_CYCLES, |w| {
            writes.push(ApuWrite {
                addr: w.addr,
                value: w.value,
            });
        });
        if !stats.returned {
            return Err(TraceError::PlayBudgetExceeded);
        }
        Ok(NsfFrameTrace {
            writes,
            cycles: stats.cycles,
            bank_switches: stats.bank_switches,
        })
    }

    /// Initializes 0-based `track` and traces `play_frames` consecutive `PLAY`
    /// frames, returning each frame's ordered [`ApuWrite`] log.
    ///
    /// # Errors
    ///
    /// Propagates [`TraceError`] if `INIT` or any `PLAY` call exceeds its budget.
    pub fn trace_track(
        &mut self,
        track: u8,
        play_frames: usize,
    ) -> Result<Vec<Vec<ApuWrite>>, TraceError> {
        self.select_track(track)?;
        let mut out = Vec::with_capacity(play_frames);
        for _ in 0..play_frames {
            out.push(self.step_play_frame()?.writes);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Clean-room 128-byte-header `.nsf` whose INIT enables Pulse 1 at 440 Hz
    /// and whose PLAY increments a zero-page counter at `$00` and writes it to
    /// Pulse 1 timer low (`$4002`) each frame.
    fn synthetic_stepping_nsf() -> Vec<u8> {
        let mut nsf = vec![0u8; 128 + 64];
        nsf[0..5].copy_from_slice(b"NESM\x1A");
        nsf[5] = 1;
        nsf[6] = 2; // 2 tracks
        nsf[7] = 1;
        nsf[8..10].copy_from_slice(&0x8000u16.to_le_bytes()); // LOAD
        nsf[10..12].copy_from_slice(&0x8000u16.to_le_bytes()); // INIT
        nsf[12..14].copy_from_slice(&0x8020u16.to_le_bytes()); // PLAY
        nsf[0x6E..0x70].copy_from_slice(&16_639u16.to_le_bytes());

        // INIT @ $8000: STA $00 (store track index), enable Pulse 1, write $4000/$4003, RTS.
        let init: &[u8] = &[
            0x85, 0x00, // STA $00
            0xA9, 0x01, 0x8D, 0x15, 0x40, // LDA #$01; STA $4015
            0xA9, 0xBF, 0x8D, 0x00, 0x40, // LDA #$BF; STA $4000
            0xA9, 0x00, 0x8D, 0x03, 0x40, // LDA #$00; STA $4003
            0x60, // RTS
        ];
        nsf[128..128 + init.len()].copy_from_slice(init);

        // PLAY @ $8020: INC $00; LDA $00; STA $4002; RTS.
        let play: &[u8] = &[
            0xE6, 0x00, // INC $00
            0xA5, 0x00, // LDA $00
            0x8D, 0x02, 0x40, // STA $4002
            0x60, // RTS
        ];
        nsf[128 + 0x20..128 + 0x20 + play.len()].copy_from_slice(play);
        nsf
    }

    #[test]
    fn traces_init_and_play_apu_register_writes_deterministically() {
        let raw = synthetic_stepping_nsf();
        let mut tracer = NsfRegisterTracer::from_bytes(&raw).expect("parse synthetic NSF");

        let init = tracer.select_track(0).expect("init track 0");
        assert_eq!(
            init.writes,
            vec![
                ApuWrite {
                    addr: 0x4015,
                    value: 0x01
                },
                ApuWrite {
                    addr: 0x4000,
                    value: 0xBF
                },
                ApuWrite {
                    addr: 0x4003,
                    value: 0x00
                },
            ]
        );
        assert!(init.cycles > 0);

        let f1 = tracer.step_play_frame().expect("play frame 1");
        let f2 = tracer.step_play_frame().expect("play frame 2");
        assert_eq!(
            f1.writes,
            vec![ApuWrite {
                addr: 0x4002,
                value: 0x01
            }]
        );
        assert_eq!(
            f2.writes,
            vec![ApuWrite {
                addr: 0x4002,
                value: 0x02
            }]
        );

        // Track 1 starts $00 at 1, so first PLAY emits 0x02.
        let frames = tracer.trace_track(1, 2).expect("trace track 1");
        assert_eq!(
            frames,
            vec![
                vec![ApuWrite {
                    addr: 0x4002,
                    value: 0x02
                }],
                vec![ApuWrite {
                    addr: 0x4002,
                    value: 0x03
                }],
            ]
        );
    }

    #[test]
    fn infinite_loop_and_unexpected_jam_fail_closed_in_init_and_play() {
        let mut play_loop = synthetic_stepping_nsf();
        // Replace PLAY @ $8020 with `JMP $8020` (infinite loop).
        play_loop[128 + 0x20..128 + 0x23].copy_from_slice(&[0x4C, 0x20, 0x80]);
        let mut tracer = NsfRegisterTracer::from_bytes(&play_loop).expect("parse");
        tracer.select_track(0).expect("init ok");
        assert_eq!(
            tracer.step_play_frame().unwrap_err(),
            TraceError::PlayBudgetExceeded
        );

        // Infinite INIT must not run on construction and must fail closed on `select_track`.
        let mut init_loop = synthetic_stepping_nsf();
        init_loop[128..131].copy_from_slice(&[0x4C, 0x00, 0x80]); // JMP $8000
        let mut init_tracer =
            NsfRegisterTracer::from_bytes(&init_loop).expect("uninit constructor skips INIT");
        assert_eq!(
            init_tracer.select_track(0).unwrap_err(),
            TraceError::InitBudgetExceeded
        );

        // Unexpected KIL opcode in driver PLAY must not pass as a valid RTS return.
        let mut play_jam = synthetic_stepping_nsf();
        play_jam[128 + 0x20] = 0x02;
        let mut jam_tracer = NsfRegisterTracer::from_bytes(&play_jam).expect("parse");
        jam_tracer.select_track(0).expect("init ok");
        assert_eq!(
            jam_tracer.step_play_frame().unwrap_err(),
            TraceError::PlayBudgetExceeded
        );
    }
}
