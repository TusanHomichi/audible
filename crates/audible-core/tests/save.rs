//! Synthetic public-API tests for save-RAM startup classification.

use audible_core::{
    BOOT_POLLS_CORRUPTED_PAYLOAD, BOOT_POLLS_INITIAL_OR_BAD_HEADER, BOOT_POLLS_VALID_EXISTING,
    POWER_ON_STALL_FRAMES, Pad, SAVE_CHECKSUM_RANGE, SAVE_HEADER_LEN, SAVE_HEADER_RANGE,
    SAVE_PROTECTED_SPANS, SAVE_RAM_LEN, SaveClassifier, SaveError, StartEvent, StartMachine,
    StartStage, StartupCondition,
};

const SYNTH_HEADER: [u8; SAVE_HEADER_LEN] = [0xA1, 0xB2, 0xC3, 0xD4, 0xE5, 0xF6, 0x79];
const SYNTH_BIAS: u16 = 0x3579;

fn synth_checksum(sram: &[u8; SAVE_RAM_LEN], bias: u16) -> u16 {
    // Use fixed offsets and a wide sum so a defect in the production ranges
    // or in the per-byte wrapping arithmetic cannot change the fixture.
    let payload: u32 = sram[1728..3838]
        .iter()
        .chain(&sram[4098..8050])
        .copied()
        .map(u32::from)
        .sum();
    (payload + u32::from(bias)) as u16
}

fn build_valid_save(header: [u8; SAVE_HEADER_LEN], bias: u16, fill: u8) -> [u8; SAVE_RAM_LEN] {
    let mut sram = [fill; SAVE_RAM_LEN];
    sram[SAVE_HEADER_RANGE].copy_from_slice(&header);
    let sum = synth_checksum(&sram, bias);
    sram[SAVE_CHECKSUM_RANGE].copy_from_slice(&sum.to_le_bytes());
    sram
}

fn write_checksum(sram: &mut [u8; SAVE_RAM_LEN], checksum: u16) {
    sram[SAVE_CHECKSUM_RANGE].copy_from_slice(&checksum.to_le_bytes());
}

fn boot_completion_host_frame(mut machine: StartMachine) -> u64 {
    for _ in 0..100 {
        let step = machine.step(Pad::EMPTY).expect("idle boot succeeds");
        if step.event == StartEvent::BootCompleted {
            assert_eq!(step.next_stage, StartStage::Intro);
            return step.sample.host_frame;
        }
    }
    panic!("machine never completed boot");
}

#[test]
fn none_boot_path_and_invalid_lengths_are_validated() {
    let classifier = SaveClassifier::new(SYNTH_HEADER, SYNTH_BIAS);
    assert_eq!(
        classifier.classify(None),
        Ok(StartupCondition::InitialOrBadHeader)
    );

    let from_none = StartMachine::from_save(None, &classifier).expect("None boots");
    assert_eq!(
        from_none,
        StartMachine::new(StartupCondition::InitialOrBadHeader)
    );
    assert_eq!(
        boot_completion_host_frame(from_none),
        u64::from(POWER_ON_STALL_FRAMES) + u64::from(BOOT_POLLS_INITIAL_OR_BAD_HEADER) + 1
    );

    for bad_len in [
        0usize, 1, 1718, 1719, 1726, 1727, 1728, 3838, 4096, 4098, 8050, 8191, 8193, 16384,
    ] {
        let buf = vec![0u8; bad_len];
        let expected = SaveError::InvalidLength {
            actual: bad_len,
            expected: SAVE_RAM_LEN,
        };
        assert_eq!(classifier.classify(Some(&buf)), Err(expected));
        assert_eq!(SaveClassifier::from_valid_save(&buf).unwrap_err(), expected);
        assert_eq!(
            StartMachine::from_save(Some(&buf), &classifier).unwrap_err(),
            expected
        );
        let msg = expected.to_string();
        assert!(msg.contains(&bad_len.to_string()));
        assert!(msg.contains(&SAVE_RAM_LEN.to_string()));
    }
}

#[test]
fn exact_partition_boundaries_and_full_image_regions() {
    assert_eq!(SAVE_RAM_LEN, 8192);
    assert_eq!(SAVE_HEADER_RANGE, 1719..1726);
    assert_eq!(SAVE_CHECKSUM_RANGE, 1726..1728);
    assert_eq!(SAVE_PROTECTED_SPANS, [1728..3838, 4098..8050]);

    let classifier = SaveClassifier::new(SYNTH_HEADER, SYNTH_BIAS);
    let base = build_valid_save(SYNTH_HEADER, SYNTH_BIAS, 0x24);
    assert_eq!(
        classifier.classify(Some(&base)),
        Ok(StartupCondition::ValidExisting)
    );

    // Every single byte offset across all 8,192 bytes falls into its exact region.
    for offset in 0..SAVE_RAM_LEN {
        let mut mutated = base;
        mutated[offset] ^= 0x01;
        let expected = if SAVE_HEADER_RANGE.contains(&offset) {
            StartupCondition::InitialOrBadHeader
        } else if SAVE_CHECKSUM_RANGE.contains(&offset)
            || SAVE_PROTECTED_SPANS[0].contains(&offset)
            || SAVE_PROTECTED_SPANS[1].contains(&offset)
        {
            StartupCondition::CorruptedPayload
        } else {
            StartupCondition::ValidExisting
        };
        assert_eq!(
            classifier.classify(Some(&mutated)),
            Ok(expected),
            "offset={offset} ({offset:#06x})"
        );
    }

    // Explicit spotlight transitions including 3838, 4098, 8050, and 8061.
    let spotlight = [
        (0usize, StartupCondition::ValidExisting),
        (1718, StartupCondition::ValidExisting),
        (1719, StartupCondition::InitialOrBadHeader),
        (1725, StartupCondition::InitialOrBadHeader),
        (1726, StartupCondition::CorruptedPayload),
        (1727, StartupCondition::CorruptedPayload),
        (1728, StartupCondition::CorruptedPayload),
        (3837, StartupCondition::CorruptedPayload),
        (3838, StartupCondition::ValidExisting),
        (4096, StartupCondition::ValidExisting),
        (4097, StartupCondition::ValidExisting),
        (4098, StartupCondition::CorruptedPayload),
        (8049, StartupCondition::CorruptedPayload),
        (8050, StartupCondition::ValidExisting),
        (8061, StartupCondition::ValidExisting),
        (8191, StartupCondition::ValidExisting),
    ];
    for (offset, expected) in spotlight {
        for bit in 0..8u8 {
            let mut mutated = base;
            mutated[offset] ^= 1 << bit;
            assert_eq!(
                classifier.classify(Some(&mutated)),
                Ok(expected),
                "offset={offset} bit={bit}"
            );
        }
    }
}

#[test]
fn wrapping_unsigned_little_endian_checksum_and_commutativity() {
    // 0x00FF + 1 -> 0x0100 (rules out 8-bit truncation to 0x0000).
    let c_zero = SaveClassifier::new(SYNTH_HEADER, 0);
    let mut sram = build_valid_save(SYNTH_HEADER, 0, 0x00);
    sram[1728] = 0xFF;
    sram[1729] = 0x01;
    write_checksum(&mut sram, 0x0100);
    assert_eq!(
        c_zero.classify(Some(&sram)),
        Ok(StartupCondition::ValidExisting)
    );
    write_checksum(&mut sram, 0x0000);
    assert_eq!(
        c_zero.classify(Some(&sram)),
        Ok(StartupCondition::CorruptedPayload)
    );

    // 0x7FFF + 1 -> 0x8000 (carry into bit 15).
    let c_half = SaveClassifier::new(SYNTH_HEADER, 0x7FFF);
    let mut sram = build_valid_save(SYNTH_HEADER, 0x7FFF, 0x00);
    sram[4098] = 0x01;
    write_checksum(&mut sram, 0x8000);
    assert_eq!(
        c_half.classify(Some(&sram)),
        Ok(StartupCondition::ValidExisting)
    );
    write_checksum(&mut sram, 0x7F00);
    assert_eq!(
        c_half.classify(Some(&sram)),
        Ok(StartupCondition::CorruptedPayload)
    );

    // 0xFFFF + 1 -> 0x0000 (mod-2^16 wrapping, NOT 1's-complement end-around 0x0001).
    let c_max = SaveClassifier::new(SYNTH_HEADER, 0xFFFF);
    let mut sram = build_valid_save(SYNTH_HEADER, 0xFFFF, 0x00);
    sram[8049] = 0x01;
    write_checksum(&mut sram, 0x0000);
    assert_eq!(
        c_max.classify(Some(&sram)),
        Ok(StartupCondition::ValidExisting)
    );
    write_checksum(&mut sram, 0x0001);
    assert_eq!(
        c_max.classify(Some(&sram)),
        Ok(StartupCondition::CorruptedPayload)
    );

    // Little-endian storage: 0x1234 stored as [0x34, 0x12], big-endian [0x12, 0x34] rejected.
    let c_le = SaveClassifier::new(SYNTH_HEADER, 0x1234);
    let mut sram = build_valid_save(SYNTH_HEADER, 0x1234, 0x00);
    assert_eq!(&sram[SAVE_CHECKSUM_RANGE], &[0x34, 0x12]);
    assert_eq!(
        c_le.classify(Some(&sram)),
        Ok(StartupCondition::ValidExisting)
    );
    sram[SAVE_CHECKSUM_RANGE].copy_from_slice(&[0x12, 0x34]);
    assert_eq!(
        c_le.classify(Some(&sram)),
        Ok(StartupCondition::CorruptedPayload)
    );

    // Unsigned u8 addition (0x7F -> 0x80 paired with 0x01 -> 0x00 preserves sum).
    let c = SaveClassifier::new(SYNTH_HEADER, SYNTH_BIAS);
    let mut sram = build_valid_save(SYNTH_HEADER, SYNTH_BIAS, 0x00);
    sram[1728] = 0x7F;
    sram[4098] = 0x01;
    let sum = synth_checksum(&sram, SYNTH_BIAS);
    write_checksum(&mut sram, sum);
    assert_eq!(c.classify(Some(&sram)), Ok(StartupCondition::ValidExisting));
    sram[1728] = 0x80;
    sram[4098] = 0x00;
    assert_eq!(c.classify(Some(&sram)), Ok(StartupCondition::ValidExisting));

    // Cross-span byte swap and +1/-1 cancellation preserve sum; XOR-preserving pair does not.
    let mut sram = build_valid_save(SYNTH_HEADER, SYNTH_BIAS, 0x10);
    sram[1728] = 0x20;
    sram[8049] = 0x90;
    let sum = synth_checksum(&sram, SYNTH_BIAS);
    write_checksum(&mut sram, sum);
    sram.swap(1728, 8049);
    assert_eq!(c.classify(Some(&sram)), Ok(StartupCondition::ValidExisting));
    sram[3837] = sram[3837].wrapping_add(1);
    sram[4098] = sram[4098].wrapping_sub(1);
    assert_eq!(c.classify(Some(&sram)), Ok(StartupCondition::ValidExisting));
    sram[1728] ^= 0x01;
    sram[1729] ^= 0x01;
    assert_eq!(
        c.classify(Some(&sram)),
        Ok(StartupCondition::CorruptedPayload)
    );

    // Full multi-wrap payload (6,062 * 0xFF = 1,545,810 = 23 * 65,536 + 38,482).
    let all_ff = build_valid_save(SYNTH_HEADER, SYNTH_BIAS, 0xFF);
    assert_eq!(
        c.classify(Some(&all_ff)),
        Ok(StartupCondition::ValidExisting)
    );
    let mut off_by_one = all_ff;
    let bumped = u16::from_le_bytes([all_ff[1726], all_ff[1727]]).wrapping_add(1);
    write_checksum(&mut off_by_one, bumped);
    assert_eq!(
        c.classify(Some(&off_by_one)),
        Ok(StartupCondition::CorruptedPayload)
    );
}

#[test]
fn header_mismatch_takes_priority_over_corrupted_checksum_and_payload() {
    let classifier = SaveClassifier::new(SYNTH_HEADER, SYNTH_BIAS);
    let base = build_valid_save(SYNTH_HEADER, SYNTH_BIAS, 0x33);

    for blank in [0x00u8, 0xFF] {
        let buf = [blank; SAVE_RAM_LEN];
        assert_eq!(
            classifier.classify(Some(&buf)),
            Ok(StartupCondition::InitialOrBadHeader)
        );
    }

    for i in 0..SAVE_HEADER_LEN {
        let mut sram = base;
        sram[SAVE_HEADER_RANGE.start + i] ^= 0x80;
        // Also corrupt stored checksum and both protected spans.
        sram[SAVE_CHECKSUM_RANGE.start] ^= 0xFF;
        sram[1728] ^= 0x55;
        sram[8049] ^= 0xAA;
        assert_eq!(
            classifier.classify(Some(&sram)),
            Ok(StartupCondition::InitialOrBadHeader),
            "header index {i}"
        );
    }
}

#[test]
fn unprotected_regions_never_change_classification() {
    let classifier = SaveClassifier::new(SYNTH_HEADER, SYNTH_BIAS);
    let valid = build_valid_save(SYNTH_HEADER, SYNTH_BIAS, 0x42);

    let mut corrupted = valid;
    corrupted[3837] ^= 0x01;

    let mut bad_header = valid;
    bad_header[SAVE_HEADER_RANGE.start] ^= 0x01;

    let unprotected = [0..1719, 3838..4098, 8050..SAVE_RAM_LEN];
    let patterns: [fn(usize) -> u8; 4] = [
        |_| 0x00,
        |_| 0xFF,
        |i| ((i.wrapping_mul(37)).wrapping_add(13)) as u8,
        |i| ((i.wrapping_mul(251)) ^ 0xA5) as u8,
    ];

    for (base, expected) in [
        (valid, StartupCondition::ValidExisting),
        (corrupted, StartupCondition::CorruptedPayload),
        (bad_header, StartupCondition::InitialOrBadHeader),
    ] {
        for pattern in patterns {
            let mut sram = base;
            for span in unprotected.clone() {
                for idx in span {
                    sram[idx] = pattern(idx);
                }
            }
            assert_eq!(classifier.classify(Some(&sram)), Ok(expected));
        }
    }
}

#[test]
fn derived_classifier_opaque_debug_and_start_machine_integration() {
    let explicit = SaveClassifier::new(SYNTH_HEADER, SYNTH_BIAS);
    let valid = build_valid_save(SYNTH_HEADER, SYNTH_BIAS, 0x17);
    let derived = SaveClassifier::from_valid_save(&valid).expect("valid baseline");

    // Debug must never leak private header bytes or additive bias.
    for classifier in [explicit, derived] {
        let dbg = format!("{classifier:?}");
        assert_eq!(dbg, "SaveClassifier { .. }");
        assert_eq!(format!("{classifier:#?}"), dbg);
    }

    let mut corrupted = valid;
    corrupted[4098] = corrupted[4098].wrapping_add(1);

    let mut bad_header = valid;
    bad_header[SAVE_HEADER_RANGE.end - 1] ^= 0x01;

    let cases: &[(Option<&[u8]>, StartupCondition, u8)] = &[
        (
            None,
            StartupCondition::InitialOrBadHeader,
            BOOT_POLLS_INITIAL_OR_BAD_HEADER,
        ),
        (
            Some(&bad_header),
            StartupCondition::InitialOrBadHeader,
            BOOT_POLLS_INITIAL_OR_BAD_HEADER,
        ),
        (
            Some(&corrupted),
            StartupCondition::CorruptedPayload,
            BOOT_POLLS_CORRUPTED_PAYLOAD,
        ),
        (
            Some(&valid),
            StartupCondition::ValidExisting,
            BOOT_POLLS_VALID_EXISTING,
        ),
    ];

    for &(save, condition, boot_polls) in cases {
        assert_eq!(explicit.classify(save), Ok(condition));
        assert_eq!(derived.classify(save), Ok(condition));
        let machine = StartMachine::from_save(save, &derived).expect("classified");
        assert_eq!(machine, StartMachine::new(condition));
        assert_eq!(
            boot_completion_host_frame(machine),
            u64::from(POWER_ON_STALL_FRAMES) + u64::from(boot_polls) + 1
        );
    }
}

#[test]
fn one_calibration_checks_new_payloads_and_rejects_another_format() {
    let source = build_valid_save(SYNTH_HEADER, SYNTH_BIAS, 0x11);
    let classifier = SaveClassifier::from_valid_save(&source).unwrap();
    let mut next = build_valid_save(SYNTH_HEADER, SYNTH_BIAS, 0xff);
    next[1800] = 0;
    next[6000] = 17;
    let checksum = synth_checksum(&next, SYNTH_BIAS);
    write_checksum(&mut next, checksum);
    assert_ne!(&source[1726..1728], &next[1726..1728]);
    assert_eq!(
        classifier.classify(Some(&next)),
        Ok(StartupCondition::ValidExisting)
    );
    write_checksum(&mut next, checksum.wrapping_add(1));
    assert_eq!(
        classifier.classify(Some(&next)),
        Ok(StartupCondition::CorruptedPayload)
    );
    next[1720] ^= 0x80;
    assert_eq!(
        classifier.classify(Some(&next)),
        Ok(StartupCondition::InitialOrBadHeader)
    );
}
