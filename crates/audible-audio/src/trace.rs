//! Clean-room per-frame `$4000..=$4017` RP2A03 APU register write tracer for
//! `.nsf` and `.nsfe` soundtracks.
//!
//! Runs the soundtrack's 6502 `INIT` and `PLAY` routines on [`rp2a03::Cpu6502`]
//! with exact NSF `$5FF8..=$5FFF` bankswitching and live [`rp2a03::Apu`] status
//! tracking, recording every ordered [`ApuWrite`] emitted per frame so extracted
//! retail soundtracks can be compared register-for-register against an NES
//! oracle (`EventTrace`).

use std::fmt;

use audible_core::ApuWrite;
use rp2a03::cpu6502::{Bus6502, Cpu6502, FLAG_I, FLAG_U};
use rp2a03::{Apu, NsfError, NsfFile, Region};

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
    /// Number of `$5FF8..=$5FFF` NSF bankswitch writes performed during this call.
    pub bank_switches: u32,
}

struct TracerBus<'a> {
    ram: [u8; 2048],
    wram: [u8; 8192],
    prg: [[u8; 4096]; 8],
    banks: [u8; 8],
    bankswitched: bool,
    rom: &'a [u8],
    trampoline: [u8; 8],
    open_bus: u8,
    apu: Apu,
    writes: Vec<ApuWrite>,
    bank_switches: u32,
}

impl<'a> TracerBus<'a> {
    fn new(file: &NsfFile<'a>) -> Self {
        let [ilo, ihi] = file.init_addr.to_le_bytes();
        let [plo, phi] = file.play_addr.to_le_bytes();
        Self {
            ram: [0; 2048],
            wram: [0; 8192],
            prg: [[0; 4096]; 8],
            banks: file.bank_init,
            bankswitched: file.is_bankswitched(),
            rom: file.data,
            trampoline: [0x20, ilo, ihi, 0x02, 0x20, plo, phi, 0x02],
            open_bus: 0,
            apu: Apu::new(file.region),
            writes: Vec::new(),
            bank_switches: 0,
        }
    }

    fn load_prg_bank(&mut self, slot: usize, bank: u8) {
        self.banks[slot] = bank;
        let start = usize::from(bank) * 4096;
        self.prg[slot].fill(0);
        if start < self.rom.len() {
            let n = (self.rom.len() - start).min(4096);
            self.prg[slot][..n].copy_from_slice(&self.rom[start..start + n]);
        }
    }

    fn reset_memory(&mut self, file: &NsfFile<'a>) {
        self.ram.fill(0);
        self.wram.fill(0);
        self.banks = file.bank_init;
        self.writes.clear();
        self.bank_switches = 0;

        if self.bankswitched {
            for slot in 0..8 {
                self.load_prg_bank(slot, self.banks[slot]);
            }
        } else {
            for bank in &mut self.prg {
                bank.fill(0);
            }
            if file.load_addr < 0x8000 {
                let start = usize::from(file.load_addr.saturating_sub(0x6000));
                let wram_len = file.data.len().min(8192usize.saturating_sub(start));
                self.wram[start..start + wram_len].copy_from_slice(&file.data[..wram_len]);
                let rest = &file.data[wram_len..];
                let mut copied = 0usize;
                for dst_bank in &mut self.prg {
                    if copied >= rest.len() {
                        break;
                    }
                    let n = (rest.len() - copied).min(4096);
                    dst_bank[..n].copy_from_slice(&rest[copied..copied + n]);
                    copied += n;
                }
            } else {
                let start = usize::from(file.load_addr - 0x8000);
                let mut src_off = 0usize;
                for (slot, dst_bank) in self.prg.iter_mut().enumerate() {
                    let slot_start = slot * 4096;
                    let slot_end = slot_start + 4096;
                    if slot_end <= start || src_off >= file.data.len() {
                        continue;
                    }
                    let dst_off = start.saturating_sub(slot_start);
                    let avail = (file.data.len() - src_off).min(4096 - dst_off);
                    dst_bank[dst_off..dst_off + avail]
                        .copy_from_slice(&file.data[src_off..src_off + avail]);
                    src_off += avail;
                }
            }
        }

        // Standard NSF pre-INIT APU state (not recorded as driver writes).
        self.apu.reset();
        let mut zero_dma = |_: u16| 0u8;
        for reg in 0x4000..=0x4013u16 {
            self.apu.write_register(reg, 0, &mut zero_dma);
        }
        self.apu.write_register(0x4015, 0x00, &mut zero_dma);
        self.apu.write_register(0x4015, 0x0F, &mut zero_dma);
        self.apu.write_register(0x4017, 0x40, &mut zero_dma);
    }

    fn read_prg(&self, addr: u16) -> u8 {
        let slot = usize::from((addr >> 12) & 7);
        let off = usize::from(addr & 0x0FFF);
        self.prg[slot][off]
    }
}

impl Bus6502 for TracerBus<'_> {
    fn read(&mut self, addr: u16) -> u8 {
        let val = match addr {
            0x0000..=0x1FFF => self.ram[usize::from(addr & 0x07FF)],
            0x3F00..=0x3F07 => self.trampoline[usize::from(addr - 0x3F00)],
            0x4015 => self.apu.read_status(self.open_bus),
            0x6000..=0x7FFF => self.wram[usize::from(addr - 0x6000)],
            0x8000..=0xFFFF => self.read_prg(addr),
            _ => self.open_bus,
        };
        self.open_bus = val;
        val
    }

    fn write(&mut self, addr: u16, val: u8) {
        self.open_bus = val;
        match addr {
            0x0000..=0x1FFF => self.ram[usize::from(addr & 0x07FF)] = val,
            0x4000..=0x4013 | 0x4015 | 0x4017 => {
                self.writes.push(ApuWrite { addr, value: val });
                let prg = &self.prg;
                let mut dma = |dma_addr: u16| {
                    let slot = usize::from((dma_addr >> 12) & 7);
                    let off = usize::from(dma_addr & 0x0FFF);
                    prg[slot][off]
                };
                self.apu.write_register(addr, val, &mut dma);
            }
            0x5FF8..=0x5FFF if self.bankswitched => {
                let slot = usize::from(addr - 0x5FF8);
                self.load_prg_bank(slot, val);
                self.bank_switches = self.bank_switches.saturating_add(1);
            }
            0x6000..=0x7FFF => self.wram[usize::from(addr - 0x6000)] = val,
            _ => {}
        }
    }
}

/// Deterministic frame-by-frame RP2A03 register write tracer for `.nsf` / `.nsfe`
/// soundtracks.
pub struct NsfRegisterTracer<'a> {
    file: NsfFile<'a>,
    cpu: Cpu6502,
    bus: TracerBus<'a>,
    play_period_cycles: u32,
    current_track: u8,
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

    /// Creates a tracer from a parsed [`NsfFile`].
    #[must_use]
    pub fn from_file(file: NsfFile<'a>) -> Self {
        let play_period_cycles = file.play_period_cycles();
        let bus = TracerBus::new(&file);
        Self {
            file,
            cpu: Cpu6502::new(),
            bus,
            play_period_cycles,
            current_track: 0,
        }
    }

    /// Parsed `.nsf` / `.nsfe` header metadata.
    #[must_use]
    pub const fn file(&self) -> &NsfFile<'a> {
        &self.file
    }

    /// Active 0-based track index.
    #[must_use]
    pub const fn current_track(&self) -> u8 {
        self.current_track
    }

    /// Selects and executes `INIT` for 0-based `track` (clamped to
    /// `0..total_songs`), returning all APU register writes emitted during `INIT`.
    ///
    /// # Errors
    ///
    /// Returns [`TraceError::InitBudgetExceeded`] if `INIT` does not return.
    pub fn select_track(&mut self, track: u8) -> Result<NsfFrameTrace, TraceError> {
        let idx = track.min(self.file.total_songs.saturating_sub(1));
        self.current_track = idx;
        self.bus.reset_memory(&self.file);

        self.cpu = Cpu6502::new();
        self.cpu.a = idx;
        self.cpu.x = u8::from(self.file.region == Region::Pal);
        self.cpu.y = 0;
        self.cpu.sp = 0xFD;
        self.cpu.p = FLAG_U | FLAG_I;
        self.cpu.pc = 0x3F00;
        self.cpu.jammed = false;

        let mut cycles = 0u32;
        while !self.cpu.jammed {
            let cyc = self.cpu.step(&mut self.bus);
            cycles = cycles.saturating_add(cyc);
            if cycles > MAX_INIT_CYCLES {
                return Err(TraceError::InitBudgetExceeded);
            }
        }

        Ok(NsfFrameTrace {
            writes: core::mem::take(&mut self.bus.writes),
            cycles,
            bank_switches: core::mem::take(&mut self.bus.bank_switches),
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
        self.bus.writes.clear();
        self.bus.bank_switches = 0;

        self.cpu.sp = 0xFD;
        self.cpu.pc = 0x3F04;
        self.cpu.jammed = false;

        let mut cycles = 0u32;
        while !self.cpu.jammed {
            let cyc = self.cpu.step(&mut self.bus);
            let stall = self.bus.apu.take_dmc_stall_cycles();
            let step = cyc.saturating_add(stall);
            cycles = cycles.saturating_add(step);
            if cycles > MAX_PLAY_CYCLES {
                return Err(TraceError::PlayBudgetExceeded);
            }
            let prg = &self.bus.prg;
            let mut dma = |dma_addr: u16| {
                let slot = usize::from((dma_addr >> 12) & 7);
                let off = usize::from(dma_addr & 0x0FFF);
                prg[slot][off]
            };
            self.bus.apu.step_cycles(step, &mut dma);
        }

        if let Some(remaining) = self.play_period_cycles.checked_sub(cycles)
            && remaining > 0
        {
            let prg = &self.bus.prg;
            let mut dma = |dma_addr: u16| {
                let slot = usize::from((dma_addr >> 12) & 7);
                let off = usize::from(dma_addr & 0x0FFF);
                prg[slot][off]
            };
            self.bus.apu.step_cycles(remaining, &mut dma);
        }

        Ok(NsfFrameTrace {
            writes: core::mem::take(&mut self.bus.writes),
            cycles,
            bank_switches: core::mem::take(&mut self.bus.bank_switches),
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
    fn infinite_loop_in_play_fails_closed_with_budget_exceeded() {
        let mut nsf = synthetic_stepping_nsf();
        // Replace PLAY @ $8020 with `JMP $8020` (infinite loop).
        nsf[128 + 0x20..128 + 0x23].copy_from_slice(&[0x4C, 0x20, 0x80]);
        let mut tracer = NsfRegisterTracer::from_bytes(&nsf).expect("parse");
        tracer.select_track(0).expect("init ok");
        assert_eq!(
            tracer.step_play_frame().unwrap_err(),
            TraceError::PlayBudgetExceeded
        );
    }
}
