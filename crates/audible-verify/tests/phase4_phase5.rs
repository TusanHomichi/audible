//! Zero-ROM tests for Phase 4 (`save`, `session`) and Phase 5 (`scenario`:
//! `PatchRam` micro-scenarios and two-emulator `cross_check_oracles`).

use audible_core::{
    ApuWrite, NES_HEIGHT, NES_PALETTE, NES_PIXEL_COUNT, NES_WIDTH, Pad, Ppu2C02,
    SAVE_CHECKSUM_RANGE, SAVE_HEADER_LEN, SAVE_HEADER_RANGE, SAVE_RAM_LEN, SaveClassifier,
    StartupCondition,
};
use audible_verify::audio::{ApuTraceFilter, ApuTraceMismatch};
use audible_verify::ppu::{IndexedVideo, PpuMismatch, PpuSnapshot};
use audible_verify::save::{SaveObserveError, SaveRamMismatch, verify_save_ram};
use audible_verify::scenario::{
    CrossCheckError, CrossCheckOptions, RamPatch, RamWatch, RamWatchMismatch, ScenarioObserveError,
    cross_check_oracles, verify_patched_scenario,
};
use audible_verify::session::{CombinedObserveError, SessionVisualOptions, verify_session_visuals};
use kit_oracle::Rgb24;
use kit_oracle::backend::{
    EmulatorBackend, EventTrace, Identity, PatchRam, SaveRam, Video, VideoInspect, WorkRam,
};
use kit_oracle::lockstep::{Position, RunError};

#[derive(Clone, Copy)]
enum SimFault {
    None,
    MutateSram {
        frame: u64,
        offset: usize,
        value: u8,
    },
    DropSram {
        frame: u64,
    },
    MutateRam {
        frame: u64,
        offset: usize,
        value: u8,
    },
    MutatePpuTile {
        frame: u64,
        col: usize,
        row: usize,
        tile: u8,
    },
    MutateIndexedPixel {
        frame: u64,
        pixel: usize,
        value: u8,
    },
    MutateApuValue {
        frame: u64,
        value: u8,
    },
    PrependRedundantApuWrite {
        frame: u64,
    },
}

/// Full-featured synthetic NES backend implementing `WorkRam`, `SaveRam`,
/// `PatchRam`, `VideoInspect`, `IndexedVideo`, `Video`, and `EventTrace`.
struct FullSyntheticNes {
    producer: &'static str,
    host_frame: u64,
    ram: [u8; 0x0800],
    sram: Option<[u8; SAVE_RAM_LEN]>,
    ppu: Ppu2C02,
    indexed: Box<[u8; NES_PIXEL_COUNT]>,
    rgb: Vec<u8>,
    apu_writes: Vec<ApuWrite>,
    fault: SimFault,
}

impl FullSyntheticNes {
    fn new(producer: &'static str, sram: Option<[u8; SAVE_RAM_LEN]>, fault: SimFault) -> Self {
        let mut ppu = Ppu2C02::new();
        ppu.palette_ram[0] = 0x11;
        ppu.clear_nametable(0, 0x00);
        let indexed = Box::new([0x11u8; NES_PIXEL_COUNT]);
        let mut rgb = Vec::with_capacity(NES_PIXEL_COUNT * 3);
        for _ in 0..NES_PIXEL_COUNT {
            rgb.extend_from_slice(&NES_PALETTE[0x11]);
        }
        Self {
            producer,
            host_frame: 0,
            ram: [0u8; 0x0800],
            sram,
            ppu,
            indexed,
            rgb,
            apu_writes: Vec::new(),
            fault,
        }
    }
}

impl EmulatorBackend for FullSyntheticNes {
    type Input = Pad;
    type Error = &'static str;

    fn identity(&self) -> Identity<'_> {
        Identity {
            producer: self.producer,
            boundary: "vblank-end",
        }
    }

    fn host_frame(&self) -> u64 {
        self.host_frame
    }

    fn advance(&mut self, input: &Self::Input) -> Result<(), Self::Error> {
        self.host_frame += 1;
        let f = self.host_frame;

        // Simple deterministic 8-bit fixed-point update from patched RAM state ($0080..=$0082).
        let rng = self.ram[0x0080].wrapping_mul(5).wrapping_add(1);
        self.ram[0x0080] = rng;
        if input.contains(Pad::RIGHT) {
            self.ram[0x0081] = self.ram[0x0081].wrapping_add(2);
        }
        self.ram[0x0082] = self.ram[0x0082].wrapping_add(1);

        self.ppu.set_tile(0, (f as usize) % 32, 2, rng);
        let color = rng & 0x3F;
        self.indexed.fill(color);
        for px in self.rgb.as_chunks_mut::<3>().0 {
            *px = NES_PALETTE[color as usize];
        }
        self.apu_writes.clear();
        self.apu_writes.push(ApuWrite {
            addr: 0x4002,
            value: rng,
        });

        match self.fault {
            SimFault::None => {}
            SimFault::MutateSram {
                frame,
                offset,
                value,
            } if frame == f => {
                if let Some(s) = &mut self.sram {
                    s[offset] = value;
                }
            }
            SimFault::DropSram { frame } if frame == f => {
                self.sram = None;
            }
            SimFault::MutateRam {
                frame,
                offset,
                value,
            } if frame == f => {
                self.ram[offset] = value;
            }
            SimFault::MutatePpuTile {
                frame,
                col,
                row,
                tile,
            } if frame == f => {
                self.ppu.set_tile(0, col, row, tile);
            }
            SimFault::MutateIndexedPixel {
                frame,
                pixel,
                value,
            } if frame == f => {
                self.indexed[pixel] = value;
                self.rgb[pixel * 3..pixel * 3 + 3].copy_from_slice(&NES_PALETTE[value as usize]);
            }
            SimFault::MutateApuValue { frame, value } if frame == f => {
                self.apu_writes[0].value = value;
            }
            SimFault::PrependRedundantApuWrite { frame } if frame == f => {
                // Insert an earlier write to the same register that is overwritten
                // before frame end, so final-register-state comparison agrees while
                // raw unnormalized hashing would differ on oracle swap.
                let addr = self.apu_writes[0].addr;
                self.apu_writes.insert(0, ApuWrite { addr, value: 0x01 });
            }
            _ => {}
        }
        Ok(())
    }
}

impl WorkRam for FullSyntheticNes {
    fn work_ram(&self, out: &mut Vec<u8>) -> Result<(), Self::Error> {
        out.clear();
        out.extend_from_slice(&self.ram);
        Ok(())
    }
}

impl PatchRam for FullSyntheticNes {
    fn patch_ram(&mut self, offset: usize, bytes: &[u8]) -> Result<(), Self::Error> {
        let end = offset
            .checked_add(bytes.len())
            .filter(|&e| e <= self.ram.len())
            .ok_or("patch out of work_ram bounds")?;
        self.ram[offset..end].copy_from_slice(bytes);
        Ok(())
    }
}

impl SaveRam for FullSyntheticNes {
    fn save_ram(&mut self) -> Result<Option<Vec<u8>>, Self::Error> {
        Ok(self.sram.map(|s| s.to_vec()))
    }
}

impl VideoInspect for FullSyntheticNes {
    type State = PpuSnapshot;

    fn video_state(&mut self) -> Result<Self::State, Self::Error> {
        Ok(PpuSnapshot::from(&self.ppu))
    }
}

impl IndexedVideo for FullSyntheticNes {
    fn indexed_video(&self, out: &mut [u8; NES_PIXEL_COUNT]) -> Result<(), Self::Error> {
        out.copy_from_slice(&*self.indexed);
        Ok(())
    }
}

impl Video for FullSyntheticNes {
    fn video(&self) -> Result<Rgb24<'_>, Self::Error> {
        Ok(Rgb24::new(NES_WIDTH, NES_HEIGHT, &self.rgb).expect("256x240 RGB24"))
    }
}

impl EventTrace for FullSyntheticNes {
    type Filter = ApuTraceFilter;
    type Event = ApuWrite;

    fn start_trace(&mut self, _filter: &Self::Filter) -> Result<(), Self::Error> {
        self.apu_writes.clear();
        Ok(())
    }

    fn drain_trace(&mut self, out: &mut Vec<Self::Event>) -> Result<(), Self::Error> {
        out.clear();
        out.append(&mut self.apu_writes);
        Ok(())
    }
}

fn valid_synthetic_sram() -> ([u8; SAVE_RAM_LEN], SaveClassifier) {
    const HDR: [u8; SAVE_HEADER_LEN] = [1, 2, 3, 4, 5, 6, 7];
    const BIAS: u16 = 0x2222;
    let mut sram = [0x09u8; SAVE_RAM_LEN];
    sram[SAVE_HEADER_RANGE].copy_from_slice(&HDR);
    let sum: u32 = sram[1728..3838]
        .iter()
        .chain(&sram[4098..8050])
        .copied()
        .map(u32::from)
        .sum();
    let checksum = (sum + u32::from(BIAS)) as u16;
    sram[SAVE_CHECKSUM_RANGE].copy_from_slice(&checksum.to_le_bytes());
    (sram, SaveClassifier::new(HDR, BIAS))
}

#[test]
fn save_ram_verification_passes_and_catches_single_byte_or_presence_drift() {
    let (sram, cls) = valid_synthetic_sram();
    let inputs = [Pad::EMPTY; 4];

    let mut r = FullSyntheticNes::new("ref", Some(sram), SimFault::None);
    let mut c = FullSyntheticNes::new("cand", Some(sram), SimFault::None);
    let verified = verify_save_ram(&mut r, &mut c, inputs, Some(&cls)).expect("SRAM matches");
    assert_eq!(verified.position.input, 4);
    assert_eq!(
        verified.final_classification,
        Some(StartupCondition::ValidExisting)
    );
    assert!(verified.final_sha256.is_some());

    // Negative control 1: single byte mutation in SRAM on frame 3.
    let mut r_mut = FullSyntheticNes::new(
        "ref",
        Some(sram),
        SimFault::MutateSram {
            frame: 3,
            offset: 0x0700,
            value: 0xFE,
        },
    );
    let mut c_mut = FullSyntheticNes::new("cand", Some(sram), SimFault::None);
    let err = verify_save_ram(&mut r_mut, &mut c_mut, inputs, Some(&cls))
        .expect_err("single SRAM byte diff must fail");
    assert_eq!(
        err,
        RunError::Observation(
            Position {
                input: 3,
                reference: 3,
                candidate: 3,
            },
            SaveObserveError::Mismatch(SaveRamMismatch::Byte { offset: 0x0700 })
        )
    );

    // Negative control 2: missing SRAM on frame 2.
    let mut r_drop = FullSyntheticNes::new("ref", Some(sram), SimFault::DropSram { frame: 2 });
    let mut c_drop = FullSyntheticNes::new("cand", Some(sram), SimFault::None);
    let err = verify_save_ram(&mut r_drop, &mut c_drop, inputs, None)
        .expect_err("missing SRAM must fail");
    assert_eq!(
        err,
        RunError::Observation(
            Position {
                input: 2,
                reference: 2,
                candidate: 2,
            },
            SaveObserveError::Mismatch(SaveRamMismatch::Presence {
                expected_present: false,
                actual_present: true,
            })
        )
    );

    // Negative control 3: empty input stream returns RunError::Empty (never panics).
    let mut r_empty = FullSyntheticNes::new("ref", Some(sram), SimFault::None);
    let mut c_empty = FullSyntheticNes::new("cand", Some(sram), SimFault::None);
    assert_eq!(
        verify_save_ram(&mut r_empty, &mut c_empty, std::iter::empty(), None),
        Err(RunError::Empty)
    );
}

#[test]
fn combined_session_visuals_checks_ppu_indexed_and_rgb24_in_one_pass() {
    let inputs = [Pad::EMPTY, Pad::RIGHT, Pad::EMPTY, Pad::RIGHT];
    let opts = SessionVisualOptions {
        check_rgb24: true,
        ..SessionVisualOptions::default()
    };

    let mut r = FullSyntheticNes::new("ref", None, SimFault::None);
    let mut c = FullSyntheticNes::new("cand", None, SimFault::None);
    let verified = verify_session_visuals(&mut r, &mut c, inputs, opts).expect("all channels ok");
    assert_eq!(verified.position.input, 4);
    assert_eq!(verified.final_indexed_sha256.len(), 64);
    assert_eq!(verified.final_rgb_receipt.unwrap().frame(), 4);

    // Negative control: PPU matches, but 1 indexed pixel differs (simulates CHR bank bug).
    let mut r_chr = FullSyntheticNes::new(
        "ref",
        None,
        SimFault::MutateIndexedPixel {
            frame: 3,
            pixel: 256 * 10 + 20,
            value: 0x30,
        },
    );
    let mut c_chr = FullSyntheticNes::new("cand", None, SimFault::None);
    let err = verify_session_visuals(&mut r_chr, &mut c_chr, inputs, opts)
        .expect_err("CHR/rasterizer pixel mismatch must fail even when PPU registers match");
    assert!(matches!(
        err,
        RunError::Observation(
            Position { input: 3, .. },
            CombinedObserveError::IndexedMismatch {
                mismatch_count: 1,
                ..
            }
        )
    ));
}

#[test]
fn patch_ram_micro_scenario_and_two_oracle_cross_check_pass_and_catch_faults() {
    let inputs = [Pad::RIGHT, Pad::RIGHT, Pad::EMPTY, Pad::RIGHT];
    let patches = [RamPatch {
        offset: 0x0080,
        bytes: vec![0x42, 0x10, 0x00],
    }];
    let watches = [
        RamWatch {
            label: "rng_seed",
            offset: 0x0080,
            len: 1,
        },
        RamWatch {
            label: "actor_x",
            offset: 0x0081,
            len: 1,
        },
    ];

    // 1. Matching patched scenario passes.
    let mut r = FullSyntheticNes::new("oracle", None, SimFault::None);
    let mut c = FullSyntheticNes::new("candidate", None, SimFault::None);
    let ok = verify_patched_scenario(&mut r, &mut c, &patches, &watches, inputs)
        .expect("patched micro-scenario passes");
    assert_eq!(ok.position.input, 4);
    assert_eq!(ok.final_watch_sha256.len(), 64);

    // 2. Mutated actor_x byte on frame 2 caught with exact watch label & address.
    let mut r_bad = FullSyntheticNes::new(
        "oracle",
        None,
        SimFault::MutateRam {
            frame: 2,
            offset: 0x0081,
            value: 0x99,
        },
    );
    let mut c_bad = FullSyntheticNes::new("candidate", None, SimFault::None);
    let err = verify_patched_scenario(&mut r_bad, &mut c_bad, &patches, &watches, inputs)
        .expect_err("actor_x drift must fail");
    assert_eq!(
        err,
        RunError::Observation(
            Position {
                input: 2,
                reference: 2,
                candidate: 2,
            },
            ScenarioObserveError::Mismatch(RamWatchMismatch {
                label: "actor_x",
                offset: 0x0081,
                expected: 0x99,
                actual: 0x14,
            })
        )
    );

    // 3. Two-emulator cross-check agrees across Work RAM + PPU + Indexed + APU.
    let mut emu_a = FullSyntheticNes::new("jgenesis-sim", None, SimFault::None);
    let mut emu_b = FullSyntheticNes::new("mesen2-sim", None, SimFault::None);
    let agreed = cross_check_oracles(&mut emu_a, &mut emu_b, inputs, CrossCheckOptions::default())
        .expect("two agreeing emulators pass");
    assert_eq!(agreed.position.input, 4);
    assert_eq!(agreed.final_work_ram_sha256.len(), 64);
    assert_eq!(agreed.final_indexed_sha256.len(), 64);
    assert_eq!(agreed.apu_trace_sha256.len(), 64);

    // 4. Two-emulator cross-check catches PPU disagreement on frame 3.
    let mut emu_a2 = FullSyntheticNes::new("jgenesis-sim", None, SimFault::None);
    let mut emu_b2 = FullSyntheticNes::new(
        "mesen2-sim",
        None,
        SimFault::MutatePpuTile {
            frame: 3,
            col: 1,
            row: 1,
            tile: 0xAA,
        },
    );
    let err = cross_check_oracles(
        &mut emu_a2,
        &mut emu_b2,
        inputs,
        CrossCheckOptions::default(),
    )
    .expect_err("PPU disagreement between emulators must fail");
    assert!(matches!(
        err,
        RunError::Observation(
            Position { input: 3, .. },
            CrossCheckError::PpuDisagreement(PpuMismatch::NametableTile {
                col: 1,
                row: 1,
                actual: 0xAA,
                ..
            })
        )
    ));

    // 5. Two-emulator cross-check catches APU register disagreement on frame 4.
    let mut emu_a3 = FullSyntheticNes::new("jgenesis-sim", None, SimFault::None);
    let mut emu_b3 = FullSyntheticNes::new(
        "mesen2-sim",
        None,
        SimFault::MutateApuValue {
            frame: 4,
            value: 0x00,
        },
    );
    let err = cross_check_oracles(
        &mut emu_a3,
        &mut emu_b3,
        inputs,
        CrossCheckOptions::default(),
    )
    .expect_err("APU disagreement between emulators must fail");
    assert!(matches!(
        err,
        RunError::Observation(
            Position { input: 4, .. },
            CrossCheckError::ApuDisagreement(ApuTraceMismatch::WriteAt { index: 0, .. })
        )
    ));

    // 6. SaveRamMismatch::Display redacts raw save-RAM byte values.
    let sram_msg = SaveRamMismatch::Byte { offset: 0x0700 }.to_string();
    assert!(sram_msg.contains("0x0700") && sram_msg.contains("$6700"));
    assert!(!sram_msg.contains("expected") && !sram_msg.contains("actual"));

    // 7. Cross-oracle APU receipt hashes the canonicalized stream, so swapping
    //    oracle order under `final_register_state_only` produces identical digests.
    let mut opts_final = CrossCheckOptions::default();
    opts_final.apu.final_register_state_only = true;
    let mut ab_a = FullSyntheticNes::new("jgenesis-sim", None, SimFault::None);
    let mut ab_b = FullSyntheticNes::new(
        "mesen2-sim",
        None,
        SimFault::PrependRedundantApuWrite { frame: 2 },
    );
    let r_ab = cross_check_oracles(&mut ab_a, &mut ab_b, inputs, opts_final)
        .expect("final-state cross-check A/B agrees");
    let mut ba_a = FullSyntheticNes::new("jgenesis-sim", None, SimFault::None);
    let mut ba_b = FullSyntheticNes::new(
        "mesen2-sim",
        None,
        SimFault::PrependRedundantApuWrite { frame: 2 },
    );
    let r_ba = cross_check_oracles(&mut ba_b, &mut ba_a, inputs, opts_final)
        .expect("final-state cross-check B/A agrees");
    assert_eq!(r_ab.apu_trace_sha256, r_ba.apu_trace_sha256);
}
