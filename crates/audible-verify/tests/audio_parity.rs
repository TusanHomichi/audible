//! Zero-ROM lockstep RP2A03 register trace tests exercising
//! `audible_audio::NsfRegisterTracer` through `audible_verify::audio::verify_apu_trace`.

use audible_audio::{NsfRegisterTracer, TraceError};
use audible_core::ApuWrite;
use audible_verify::audio::{
    ApuObserveError, ApuTraceFilter, ApuTraceMismatch, ApuTraceOptions, verify_apu_trace,
};
use kit_oracle::backend::{EmulatorBackend, EventTrace, Identity};
use kit_oracle::lockstep::{Position, RunError};

/// Builds a clean-room bankswitched 2-track `.nsf` (`$5FFA` bank switching)
/// exercising both bank 1 and bank 2 note tables during `PLAY`.
fn synthetic_bankswitched_nsf() -> Vec<u8> {
    // 3 × 4 KiB banks:
    // - bank 0 mapped at $8000..$8FFF (INIT & PLAY driver)
    // - bank 1 mapped at $A000..$AFFF (track 0 note table)
    // - bank 2 mapped at $A000..$AFFF (track 1 note table)
    let mut nsf = vec![0u8; 128 + 3 * 4096];
    nsf[0..5].copy_from_slice(b"NESM\x1A");
    nsf[5] = 1;
    nsf[6] = 2; // 2 tracks
    nsf[7] = 1;
    nsf[8..10].copy_from_slice(&0x8000u16.to_le_bytes()); // LOAD
    nsf[10..12].copy_from_slice(&0x8000u16.to_le_bytes()); // INIT
    nsf[12..14].copy_from_slice(&0x8030u16.to_le_bytes()); // PLAY
    nsf[0x6E..0x70].copy_from_slice(&16_639u16.to_le_bytes());
    nsf[0x70..0x78].copy_from_slice(&[0, 0, 1, 0, 0, 0, 0, 0]);

    // INIT @ $8000:
    //   STA $01        ; save 0-based track index
    //   CLC; ADC #$01  ; bank = track + 1
    //   STA $5FFA      ; map bank 1 or 2 into $A000
    //   LDA #$00; STA $00 ; frame index = 0
    //   LDA #$01; STA $4015
    //   LDA #$BF; STA $4000
    //   LDA #$00; STA $4003
    //   RTS
    let init: &[u8] = &[
        0x85, 0x01, // STA $01
        0x18, 0x69, 0x01, // CLC; ADC #$01
        0x8D, 0xFA, 0x5F, // STA $5FFA
        0xA9, 0x00, 0x85, 0x00, // LDA #$00; STA $00
        0xA9, 0x01, 0x8D, 0x15, 0x40, // LDA #$01; STA $4015
        0xA9, 0xBF, 0x8D, 0x00, 0x40, // LDA #$BF; STA $4000
        0xA9, 0x00, 0x8D, 0x03, 0x40, // LDA #$00; STA $4003
        0x60, // RTS
    ];
    nsf[128..128 + init.len()].copy_from_slice(init);

    // PLAY @ $8030:
    //   LDX $00
    //   LDA $A000,X    ; read period low from switched bank
    //   STA $4002
    //   LDA $A010,X    ; read volume/duty from switched bank
    //   STA $4000
    //   INC $00
    //   RTS
    let play: &[u8] = &[
        0xA6, 0x00, // LDX $00
        0xBD, 0x00, 0xA0, // LDA $A000,X
        0x8D, 0x02, 0x40, // STA $4002
        0xBD, 0x10, 0xA0, // LDA $A010,X
        0x8D, 0x00, 0x40, // STA $4000
        0xE6, 0x00, // INC $00
        0x60, // RTS
    ];
    nsf[128 + 0x30..128 + 0x30 + play.len()].copy_from_slice(play);

    // Bank 1 ($A000): track 0 notes
    let b1 = 128 + 4096;
    nsf[b1..b1 + 8].copy_from_slice(&[0xD5, 0xBE, 0xA9, 0x9F, 0x8E, 0x7E, 0x70, 0x6A]);
    nsf[b1 + 0x10..b1 + 0x18].copy_from_slice(&[0xBF, 0xBE, 0xBD, 0xBC, 0xBB, 0xBA, 0xB9, 0xB8]);

    // Bank 2 ($A000): track 1 notes
    let b2 = 128 + 2 * 4096;
    nsf[b2..b2 + 8].copy_from_slice(&[0x70, 0x7E, 0x8E, 0x9F, 0xA9, 0xBE, 0xD5, 0xEE]);
    nsf[b2 + 0x10..b2 + 0x18].copy_from_slice(&[0x7F, 0x7E, 0x7D, 0x7C, 0x7B, 0x7A, 0x79, 0x78]);

    nsf
}

/// Candidate `EventTrace` adapter driving [`NsfRegisterTracer`] one frame per input.
/// Input `Some(track)` switches to `track` (recording INIT + first PLAY); `None`
/// steps one `PLAY` frame.
struct NsfTraceCandidate<'a> {
    tracer: NsfRegisterTracer<'a>,
    host_frame: u64,
    active_filter: Option<ApuTraceFilter>,
    last_writes: Vec<ApuWrite>,
}

impl<'a> NsfTraceCandidate<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            tracer: NsfRegisterTracer::from_bytes(bytes).expect("valid NSF"),
            host_frame: 0,
            active_filter: None,
            last_writes: Vec::new(),
        }
    }
}

impl EmulatorBackend for NsfTraceCandidate<'_> {
    type Input = Option<u8>;
    type Error = TraceError;

    fn identity(&self) -> Identity<'_> {
        Identity {
            producer: "audible-audio::NsfRegisterTracer",
            boundary: "nsf play frame",
        }
    }

    fn host_frame(&self) -> u64 {
        self.host_frame
    }

    fn advance(&mut self, input: &Self::Input) -> Result<(), Self::Error> {
        self.last_writes.clear();
        if let Some(track) = *input {
            let init = self.tracer.select_track(track)?;
            self.last_writes.extend(init.writes);
        }
        let play = self.tracer.step_play_frame()?;
        self.last_writes.extend(play.writes);
        self.host_frame = self.host_frame.wrapping_add(1);
        Ok(())
    }
}

impl EventTrace for NsfTraceCandidate<'_> {
    type Filter = ApuTraceFilter;
    type Event = ApuWrite;

    fn start_trace(&mut self, filter: &Self::Filter) -> Result<(), Self::Error> {
        self.active_filter = Some(*filter);
        self.last_writes.clear();
        Ok(())
    }

    fn drain_trace(&mut self, out: &mut Vec<Self::Event>) -> Result<(), Self::Error> {
        out.clear();
        if let Some(filter) = self.active_filter {
            out.extend(self.last_writes.drain(..).filter(|&w| filter.accepts(w)));
        } else {
            out.append(&mut self.last_writes);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum AudioFault {
    None,
    MutateWriteValue { frame: u64, index: usize, value: u8 },
    DropLastWrite { frame: u64 },
    InjectExtraWrite { frame: u64, write: ApuWrite },
    InjectInvalidBusAddr { frame: u64, addr: u16, value: u8 },
}

/// Synthetic reference oracle wrapping an independent [`NsfTraceCandidate`] with
/// fault injection for negative controls.
struct SyntheticAudioOracle<'a> {
    inner: NsfTraceCandidate<'a>,
    fault: AudioFault,
    raw_writes: Vec<ApuWrite>,
}

impl<'a> SyntheticAudioOracle<'a> {
    fn new(bytes: &'a [u8], fault: AudioFault) -> Self {
        Self {
            inner: NsfTraceCandidate::new(bytes),
            fault,
            raw_writes: Vec::new(),
        }
    }
}

impl EmulatorBackend for SyntheticAudioOracle<'_> {
    type Input = Option<u8>;
    type Error = TraceError;

    fn identity(&self) -> Identity<'_> {
        Identity {
            producer: "synthetic-audio-oracle",
            boundary: "nmi audio frame",
        }
    }

    fn host_frame(&self) -> u64 {
        self.inner.host_frame()
    }

    fn advance(&mut self, input: &Self::Input) -> Result<(), Self::Error> {
        self.inner.advance(input)?;
        self.raw_writes.clear();
        self.inner.drain_trace(&mut self.raw_writes)?;
        let f = self.inner.host_frame();
        match self.fault {
            AudioFault::None => {}
            AudioFault::MutateWriteValue {
                frame,
                index,
                value,
            } if frame == f => {
                self.raw_writes[index].value = value;
            }
            AudioFault::DropLastWrite { frame } if frame == f => {
                self.raw_writes.pop();
            }
            AudioFault::InjectExtraWrite { frame, write } if frame == f => {
                self.raw_writes.push(write);
            }
            AudioFault::InjectInvalidBusAddr { frame, addr, value } if frame == f => {
                self.raw_writes.push(ApuWrite { addr, value });
            }
            _ => {}
        }
        Ok(())
    }
}

impl EventTrace for SyntheticAudioOracle<'_> {
    type Filter = ApuTraceFilter;
    type Event = ApuWrite;

    fn start_trace(&mut self, filter: &Self::Filter) -> Result<(), Self::Error> {
        self.inner.start_trace(filter)?;
        self.raw_writes.clear();
        Ok(())
    }

    fn drain_trace(&mut self, out: &mut Vec<Self::Event>) -> Result<(), Self::Error> {
        out.clear();
        out.append(&mut self.raw_writes);
        Ok(())
    }
}

#[test]
fn matching_bankswitched_nsf_passes_lockstep_apu_register_trace() {
    let nsf = synthetic_bankswitched_nsf();
    // Select track 0, run 4 frames, switch to track 1, run 4 frames.
    let inputs = [Some(0), None, None, None, Some(1), None, None, None];

    let mut reference = SyntheticAudioOracle::new(&nsf, AudioFault::None);
    let mut candidate = NsfTraceCandidate::new(&nsf);
    let verified = verify_apu_trace(
        &mut reference,
        &mut candidate,
        inputs,
        ApuTraceOptions::default(),
    )
    .expect("identical bankswitched NSF trace passes");

    assert_eq!(verified.position.input, 8);
    // 2 tracks × (3 INIT writes + 4 × 2 PLAY writes) = 22 total register writes.
    assert_eq!(verified.total_writes, 22);
    assert_eq!(verified.trace_sha256.len(), 64);
}

#[test]
fn negative_controls_catch_wrong_value_dropped_write_invalid_addr_and_frame_counter_filter() {
    let nsf = synthetic_bankswitched_nsf();
    let inputs = [Some(0), None, None, None];

    // 1. Wrong register value on frame 3, write index 0 ($4002 period low).
    let mut r_val = SyntheticAudioOracle::new(
        &nsf,
        AudioFault::MutateWriteValue {
            frame: 3,
            index: 0,
            value: 0xFF,
        },
    );
    let mut c_val = NsfTraceCandidate::new(&nsf);
    let err = verify_apu_trace(&mut r_val, &mut c_val, inputs, ApuTraceOptions::default())
        .expect_err("wrong register value must fail");
    assert_eq!(
        err,
        RunError::Observation(
            Position {
                input: 3,
                reference: 3,
                candidate: 3,
            },
            ApuObserveError::Mismatch(ApuTraceMismatch::WriteAt {
                index: 0,
                expected: ApuWrite {
                    addr: 0x4002,
                    value: 0xFF,
                },
                actual: ApuWrite {
                    addr: 0x4002,
                    value: 0xA9,
                },
            })
        )
    );
    assert_eq!(r_val.host_frame(), 3);

    // 2. Dropped write on frame 2.
    let mut r_drop = SyntheticAudioOracle::new(&nsf, AudioFault::DropLastWrite { frame: 2 });
    let mut c_drop = NsfTraceCandidate::new(&nsf);
    let err = verify_apu_trace(&mut r_drop, &mut c_drop, inputs, ApuTraceOptions::default())
        .expect_err("dropped write must fail");
    assert_eq!(
        err,
        RunError::Observation(
            Position {
                input: 2,
                reference: 2,
                candidate: 2,
            },
            ApuObserveError::Mismatch(ApuTraceMismatch::WriteCount {
                expected: 1,
                actual: 2,
                first_extra_or_missing: ApuWrite {
                    addr: 0x4000,
                    value: 0xBE,
                },
            })
        )
    );

    // 3. Non-APU bus address ($4014 OAM DMA) fails closed.
    let mut r_dma = SyntheticAudioOracle::new(
        &nsf,
        AudioFault::InjectInvalidBusAddr {
            frame: 2,
            addr: 0x4014,
            value: 0x02,
        },
    );
    let mut c_dma = NsfTraceCandidate::new(&nsf);
    let err = verify_apu_trace(&mut r_dma, &mut c_dma, inputs, ApuTraceOptions::default())
        .expect_err("OAM DMA $4014 write must fail closed");
    assert_eq!(
        err,
        RunError::Observation(
            Position {
                input: 2,
                reference: 2,
                candidate: 2,
            },
            ApuObserveError::Mismatch(ApuTraceMismatch::InvalidAddress {
                from_reference: true,
                write: ApuWrite {
                    addr: 0x4014,
                    value: 0x02,
                },
            })
        )
    );

    // 4. Extra $4017 frame-counter write fails under AllRegisters, passes under WithoutFrameCounter.
    let fc_fault = AudioFault::InjectExtraWrite {
        frame: 2,
        write: ApuWrite {
            addr: 0x4017,
            value: 0x40,
        },
    };
    let mut r_fc_strict = SyntheticAudioOracle::new(&nsf, fc_fault);
    let mut c_fc_strict = NsfTraceCandidate::new(&nsf);
    assert!(
        verify_apu_trace(
            &mut r_fc_strict,
            &mut c_fc_strict,
            inputs,
            ApuTraceOptions {
                filter: ApuTraceFilter::AllRegisters,
                ..ApuTraceOptions::default()
            }
        )
        .is_err()
    );
    let mut r_fc_skip = SyntheticAudioOracle::new(&nsf, fc_fault);
    let mut c_fc_skip = NsfTraceCandidate::new(&nsf);
    verify_apu_trace(
        &mut r_fc_skip,
        &mut c_fc_skip,
        inputs,
        ApuTraceOptions {
            filter: ApuTraceFilter::WithoutFrameCounter,
            ..ApuTraceOptions::default()
        },
    )
    .expect("WithoutFrameCounter ignores $4017 frame-counter writes");

    // 5. Redundant same-register write fails strict sequence mode, passes final_register_state_only.
    let dup_fault = AudioFault::InjectExtraWrite {
        frame: 2,
        write: ApuWrite {
            addr: 0x4000,
            value: 0xBE,
        },
    };
    let mut r_dup_strict = SyntheticAudioOracle::new(&nsf, dup_fault);
    let mut c_dup_strict = NsfTraceCandidate::new(&nsf);
    assert!(
        verify_apu_trace(
            &mut r_dup_strict,
            &mut c_dup_strict,
            inputs,
            ApuTraceOptions::default()
        )
        .is_err()
    );
    let mut r_dup_final = SyntheticAudioOracle::new(&nsf, dup_fault);
    let mut c_dup_final = NsfTraceCandidate::new(&nsf);
    verify_apu_trace(
        &mut r_dup_final,
        &mut c_dup_final,
        inputs,
        ApuTraceOptions {
            final_register_state_only: true,
            ..ApuTraceOptions::default()
        },
    )
    .expect("final_register_state_only collapses redundant writes");
}
