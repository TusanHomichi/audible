//! Zero-ROM synthetic and negative-control tests for `audible_verify::ppu`.
//!
//! Proves that structural [`PpuSnapshot`] diffing, 6-bit [`IndexedFrame`]
//! diffing, and `Rgb24` [`verify_video_frames`] pass on identical outputs and
//! fail at the exact field, pixel, and frame on targeted single-byte mutations.

use audible_core::{
    CHR_1K_BYTES, FormationSet, FrameBuffer, GameSession, KitPalette, LeagueData, NES_HEIGHT,
    NES_PALETTE, NES_PIXEL_COUNT, NES_WIDTH, OffenseStyle, Pad, PlayMenuEntry, PlayerData,
    RetailBlock4x4, RetailHelmet, RetailNsfTracks, RetailPalettes, RetailPresentation,
    ScanlineBand, StartupCondition, TeamData, TeamUniform,
};
use audible_verify::ppu::{
    GameSessionCandidate, IndexedFrame, IndexedFrameError, IndexedObserveError,
    IndexedPixelMismatch, IndexedVideo, NametableScope, OamCompareMode, PpuDiffOptions,
    PpuMismatch, PpuObserveError, PpuSnapshot, SessionCandidateError, VideoObserveError,
    verify_indexed_frames, verify_ppu_state, verify_video_frames,
};
use kit_oracle::backend::{EmulatorBackend, Identity, Video, VideoInspect};
use kit_oracle::lockstep::{Position, RunError};
use kit_oracle::{Mismatch as PixelMismatch, Region, Rgb24};

fn synthetic_league_with_retail() -> LeagueData {
    let mut chr_banks = vec![0u8; 128 * CHR_1K_BYTES];
    // Give several tile indices distinct 2bpp patterns so rendering produces rich pixels.
    for bank in 0..128usize {
        for tile in 1..64usize {
            let base = bank * CHR_1K_BYTES + tile * 16;
            let p0 = ((tile as u8).wrapping_mul(37)).wrapping_add(bank as u8);
            let p1 = ((tile as u8).wrapping_mul(73)).wrapping_add((bank as u8) ^ 0x55);
            chr_banks[base..base + 8].fill(p0);
            chr_banks[base + 8..base + 16].fill(p1);
        }
    }

    let make_player = |i: usize| PlayerData {
        first_name: format!("p{i}"),
        last_name: format!("LAST{i}"),
        jersey: (i as u8) + 1,
        rush_speed: 50,
        rushing_power: 50,
        max_speed: 50,
        hitting_power: 50,
        pass_speed: 50,
        pass_control: 50,
        pass_accuracy: 50,
        avoid_pass_block: 50,
        ball_control: 50,
        receiving: 50,
        pass_interceptions: 50,
        quickness: 50,
        kicking_ability: 50,
        avoid_kick_block: 50,
    };

    let teams: Vec<TeamData> = (0..28usize)
        .map(|id| TeamData {
            id: id as u8,
            code: format!("T{id:02}"),
            name: format!("TEAM {id:02}"),
            conference: u8::from(id >= 14),
            offense_style: OffenseStyle::LeanRun,
            base_formation: FormationSet::TwoWide,
            kick_returner: 2,
            punt_returner: 3,
            uniform: TeamUniform {
                home: KitPalette {
                    pants: 0x30,
                    skin: 0x27,
                    jersey: 0x16,
                },
                away: KitPalette {
                    pants: 0x30,
                    skin: 0x27,
                    jersey: 0x12,
                },
            },
            playbook: [0, 1, 2, 3, 4, 5, 6, 7],
            roster: (0..30).map(make_player).collect(),
        })
        .collect();

    let plays: Vec<PlayMenuEntry> = (0..64)
        .map(|i| PlayMenuEntry {
            name: format!("PLAY {i:02}"),
            formation: 0,
            is_pass: i >= 32,
            run_carrier_actor: 1,
        })
        .collect();

    let retail = RetailPresentation {
        team_abbrs: (0..30).map(|i| format!("T{i:02}")).collect(),
        team_cities: (0..28).map(|i| format!("CITY{i}")).collect(),
        team_mascots: (0..30).map(|i| format!("CLUB{i}")).collect(),
        big_font_top: [0x41; 128],
        big_font_bot: [0x42; 128],
        palettes: RetailPalettes {
            title_bg: [
                0x0F, 0x30, 0x21, 0x11, 0x0F, 0x25, 0x30, 0x16, 0x0F, 0x28, 0x30, 0x17, 0x0F, 0x2A,
                0x30, 0x1A,
            ],
            menu_bg: [
                0x11, 0x30, 0x25, 0x0F, 0x11, 0x28, 0x30, 0x0F, 0x11, 0x21, 0x30, 0x0F, 0x11, 0x16,
                0x30, 0x0F,
            ],
            menu_sp: [
                0x11, 0x30, 0x25, 0x16, 0x11, 0x28, 0x30, 0x0F, 0x11, 0x21, 0x30, 0x0F, 0x11, 0x30,
                0x27, 0x16,
            ],
            team_select_bg: [0x11; 16],
            team_select_sp: [0x11; 16],
            coin_toss_bg: [0x21; 16],
            field_bg: [0x1A; 16],
            playbook_bg: [0x1A; 16],
            playbook_sp: [0x1A; 16],
        },
        menu_shield_oam: vec![[0x01, 0x10]; 70],
        team_helmets: (0..28)
            .map(|_| RetailHelmet {
                tiles: [1, 2, 3, 4],
                bg_pal: 1,
                overlays: Vec::new(),
            })
            .collect(),
        title_start_bytes: b"START GAME".to_vec(),
        title_copyright: "SYNTHETIC".to_owned(),
        title_licensee: "CLEAN ROOM".to_owned(),
        title_licensed_by: "MIT".to_owned(),
        title_logo_blocks: vec![
            RetailBlock4x4 {
                tiles: [1; 16],
                attr: 0x00,
            };
            15
        ],
        menu_brand: "AUDIB".to_owned(),
        menu_subtitle: "FOOTBALL  ".to_owned(),
        menu_header_attrs: [0x55, 0x55, 0x55],
        menu_box_header: "1991 LG ".to_owned(),
        main_menu_rows: vec![
            "PRESEASON".to_owned(),
            "SEASON GAME".to_owned(),
            "ALL-STAR".to_owned(),
            "TEAM DATA".to_owned(),
        ],
        preseason_modes: vec!["MAN VS COM".to_owned(); 6],
        team_select_left: "PRESEASON".to_owned(),
        team_select_right: "SELECT TEAM".to_owned(),
        conf1_banner: b"CONF 1".to_vec(),
        conf2_banner: b"CONF 2".to_vec(),
        stadium_blocks: vec![
            RetailBlock4x4 {
                tiles: [2; 16],
                attr: 0x00,
            };
            10
        ],
        midfield_50_blocks: vec![
            RetailBlock4x4 {
                tiles: [3; 16],
                attr: 0x00,
            };
            6
        ],
        nsf_tracks: RetailNsfTracks {
            title: 1,
            menu: 1,
            play_call: 2,
            on_field: 3,
            touchdown: 4,
            turnover: 5,
            halftime: 6,
            post_game: 7,
        },
    };

    LeagueData {
        pack_name: "Synthetic".to_owned(),
        year: 1991,
        quarter_seconds: 300,
        clock_rate: 1,
        teams,
        plays,
        schedule: vec![Vec::new(); 17],
        all_stars: [Vec::new(), Vec::new()],
        chr_banks,
        retail: Some(retail),
    }
}

/// Advances a [`GameSession`] from power-on (`ValidExisting`) to the active
/// Title screen where `compose_ppu()` returns `Some`.
fn session_at_title() -> GameSession {
    let mut session = GameSession::new(
        synthetic_league_with_retail(),
        StartupCondition::ValidExisting,
    );
    // PowerOn (5) + Boot (14) + Intro wait (6) + skip press + IntroToTitle (3) = 29 frames,
    // plus 4 Title fade-in frames so the Title palette is lit and starfield OAM is visible.
    for _ in 0..24 {
        session.step(Pad::EMPTY);
    }
    session.step(Pad::START);
    for _ in 0..8 {
        session.step(Pad::EMPTY);
    }
    assert!(
        session.compose_ppu().is_some(),
        "expected Title screen to compose via Ppu2C02"
    );
    session
}

#[derive(Clone)]
enum PpuFault {
    None,
    MutateTile {
        frame: u64,
        nt: usize,
        col: usize,
        row: usize,
        tile: u8,
    },
    MutateAttr {
        frame: u64,
        nt: usize,
        index: usize,
        value: u8,
    },
    MutatePalette {
        frame: u64,
        index: usize,
        value: u8,
    },
    MutateOamSlot {
        frame: u64,
        slot: usize,
        entry: [u8; 4],
    },
    SwapOamSlots {
        frame: u64,
        a: usize,
        b: usize,
    },
    MutateIndexedPixel {
        frame: u64,
        x: usize,
        y: usize,
        value: u8,
    },
    CorruptIndexedColor {
        frame: u64,
        pixel: usize,
        value: u8,
    },
    AddBand {
        frame: u64,
        band: ScanlineBand,
    },
}

/// Synthetic reference backend mirroring a [`GameSessionCandidate`] with
/// optional targeted fault injection for negative-control testing.
struct SyntheticPpuOracle {
    inner: GameSessionCandidate,
    palette: [[u8; 3]; 64],
    fault: PpuFault,
    ppu_override: Option<PpuSnapshot>,
    indexed_override: Box<[u8; NES_PIXEL_COUNT]>,
    fb_override: FrameBuffer,
}

impl SyntheticPpuOracle {
    fn new(session: GameSession, palette: [[u8; 3]; 64], fault: PpuFault) -> Self {
        Self {
            inner: GameSessionCandidate::with_palette(session, palette),
            palette,
            fault,
            ppu_override: None,
            indexed_override: Box::new([0u8; NES_PIXEL_COUNT]),
            fb_override: FrameBuffer::new(),
        }
    }

    fn apply_faults(&mut self) {
        let frame = self.inner.host_frame();
        let mut snap = self.inner.video_state().expect("2C02 screen");
        let mut indexed = [0u8; NES_PIXEL_COUNT];
        self.inner
            .indexed_video(&mut indexed)
            .expect("2C02 indexed");

        match &self.fault {
            PpuFault::None => {}
            &PpuFault::MutateTile {
                frame: f,
                nt,
                col,
                row,
                tile,
            } if f == frame => {
                snap.nametables[nt][row * 32 + col] = tile;
            }
            &PpuFault::MutateAttr {
                frame: f,
                nt,
                index,
                value,
            } if f == frame => {
                snap.nametables[nt][960 + index] = value;
            }
            &PpuFault::MutatePalette {
                frame: f,
                index,
                value,
            } if f == frame => {
                snap.palette_ram[index] = value;
            }
            &PpuFault::MutateOamSlot {
                frame: f,
                slot,
                entry,
            } if f == frame => {
                snap.oam[slot * 4..slot * 4 + 4].copy_from_slice(&entry);
            }
            &PpuFault::SwapOamSlots { frame: f, a, b } if f == frame => {
                let mut ea = [0u8; 4];
                let mut eb = [0u8; 4];
                ea.copy_from_slice(&snap.oam[a * 4..a * 4 + 4]);
                eb.copy_from_slice(&snap.oam[b * 4..b * 4 + 4]);
                snap.oam[a * 4..a * 4 + 4].copy_from_slice(&eb);
                snap.oam[b * 4..b * 4 + 4].copy_from_slice(&ea);
            }
            &PpuFault::MutateIndexedPixel {
                frame: f,
                x,
                y,
                value,
            } if f == frame => {
                indexed[y * NES_WIDTH + x] = value;
            }
            &PpuFault::CorruptIndexedColor {
                frame: f,
                pixel,
                value,
            } if f == frame => {
                indexed[pixel] = value;
            }
            PpuFault::AddBand { frame: f, band } if *f == frame => {
                snap.bands.push(*band);
            }
            _ => {}
        }

        // Re-render RGB24 from the (possibly mutated) indexed buffer using `self.palette`.
        self.indexed_override.copy_from_slice(&indexed);
        self.fb_override
            .fill_from_indexed(&self.indexed_override, &self.palette);
        self.ppu_override = Some(snap);
    }
}

impl EmulatorBackend for SyntheticPpuOracle {
    type Input = Pad;
    type Error = SessionCandidateError;

    fn identity(&self) -> Identity<'_> {
        Identity {
            producer: "synthetic-ppu-oracle",
            boundary: "host frame",
        }
    }

    fn host_frame(&self) -> u64 {
        self.inner.host_frame()
    }

    fn advance(&mut self, input: &Self::Input) -> Result<(), Self::Error> {
        self.inner.advance(input)?;
        self.apply_faults();
        Ok(())
    }
}

impl VideoInspect for SyntheticPpuOracle {
    type State = PpuSnapshot;

    fn video_state(&mut self) -> Result<Self::State, Self::Error> {
        self.ppu_override
            .clone()
            .ok_or(SessionCandidateError::Non2C02Screen)
    }
}

impl IndexedVideo for SyntheticPpuOracle {
    fn indexed_video(&self, out: &mut [u8; NES_PIXEL_COUNT]) -> Result<(), Self::Error> {
        out.copy_from_slice(&*self.indexed_override);
        Ok(())
    }
}

impl Video for SyntheticPpuOracle {
    fn video(&self) -> Result<Rgb24<'_>, Self::Error> {
        Ok(
            Rgb24::new(NES_WIDTH, NES_HEIGHT, self.fb_override.as_rgb24())
                .expect("FrameBuffer is 256x240 RGB24"),
        )
    }
}

#[test]
fn matching_title_to_main_menu_passes_ppu_state_indexed_and_rgb24_lockstep() {
    // 10 frames on Title -> START confirm -> 132 frames to Main Menu -> 10 menu frames.
    let mut tape = [Pad::EMPTY; 155];
    tape[10] = Pad::START;
    tape[145] = Pad::DOWN;
    tape[148] = Pad::UP;

    // 1. Structural PPU state lockstep.
    let mut reference = SyntheticPpuOracle::new(session_at_title(), NES_PALETTE, PpuFault::None);
    let mut candidate = GameSessionCandidate::new(session_at_title());
    let pos = verify_ppu_state(
        &mut reference,
        &mut candidate,
        tape.iter().copied(),
        PpuDiffOptions::default(),
    )
    .expect("identical PPU hardware state passes");
    assert_eq!(pos.input, tape.len() as u64);

    // 2. Palette-independent 6-bit indexed frame lockstep (even when oracle uses a different RGB palette!).
    let mut alt_palette = NES_PALETTE;
    alt_palette[0x11] = [0x12, 0x34, 0x56];
    let mut reference_idx =
        SyntheticPpuOracle::new(session_at_title(), alt_palette, PpuFault::None);
    let mut candidate_idx = GameSessionCandidate::new(session_at_title());
    let idx_verified = verify_indexed_frames(
        &mut reference_idx,
        &mut candidate_idx,
        tape.iter().copied(),
        IndexedFrame::full_region(),
    )
    .expect("6-bit indexed frames match despite differing RGB palettes");
    assert_eq!(idx_verified.position.input, tape.len() as u64);
    assert_eq!(idx_verified.final_sha256.len(), 64);

    // 3. Shared-palette RGB24 lockstep + FrameReceipt.
    let mut reference_rgb =
        SyntheticPpuOracle::new(session_at_title(), alt_palette, PpuFault::None);
    let mut candidate_rgb = GameSessionCandidate::with_palette(session_at_title(), alt_palette);
    let rgb_verified = verify_video_frames(
        &mut reference_rgb,
        &mut candidate_rgb,
        tape.iter().copied(),
        IndexedFrame::full_region(),
    )
    .expect("shared-palette RGB24 frames match");
    assert_eq!(rgb_verified.position.input, tape.len() as u64);
    assert_eq!(rgb_verified.final_receipt.frame(), tape.len() as u64);
    assert_eq!(
        rgb_verified.final_receipt.dimensions(),
        (NES_WIDTH, NES_HEIGHT)
    );
}

#[test]
fn negative_controls_catch_exact_ppu_tile_attr_palette_oam_and_band_mutations() {
    let tape = [Pad::EMPTY; 6];

    // 1. Nametable tile mutation on frame 3 at (12, 18).
    let mut r_tile = SyntheticPpuOracle::new(
        session_at_title(),
        NES_PALETTE,
        PpuFault::MutateTile {
            frame: 3,
            nt: 0,
            col: 12,
            row: 18,
            tile: 0xEE,
        },
    );
    let mut c_tile = GameSessionCandidate::new(session_at_title());
    let err = verify_ppu_state(
        &mut r_tile,
        &mut c_tile,
        tape.iter().copied(),
        PpuDiffOptions::default(),
    )
    .expect_err("tile mutation must fail");
    assert!(matches!(
        err,
        RunError::Observation(
            Position { input: 3, .. },
            PpuObserveError::Mismatch(PpuMismatch::NametableTile {
                nt: 0,
                col: 12,
                row: 18,
                expected: 0xEE,
                ..
            })
        )
    ));
    // Stopped immediately on frame 3.
    assert_eq!(r_tile.host_frame(), 3);

    // 2. Nametable attribute byte mutation on frame 4.
    let mut r_attr = SyntheticPpuOracle::new(
        session_at_title(),
        NES_PALETTE,
        PpuFault::MutateAttr {
            frame: 4,
            nt: 0,
            index: 10,
            value: 0xAA,
        },
    );
    let mut c_attr = GameSessionCandidate::new(session_at_title());
    let err = verify_ppu_state(
        &mut r_attr,
        &mut c_attr,
        tape.iter().copied(),
        PpuDiffOptions::default(),
    )
    .expect_err("attr mutation must fail");
    assert!(matches!(
        err,
        RunError::Observation(
            Position { input: 4, .. },
            PpuObserveError::Mismatch(PpuMismatch::NametableAttr {
                nt: 0,
                index: 10,
                expected: 0xAA,
                ..
            })
        )
    ));

    // 3. Palette RAM mutation on frame 2.
    let mut r_pal = SyntheticPpuOracle::new(
        session_at_title(),
        NES_PALETTE,
        PpuFault::MutatePalette {
            frame: 2,
            index: 1,
            value: 0x16,
        },
    );
    let mut c_pal = GameSessionCandidate::new(session_at_title());
    let err = verify_ppu_state(
        &mut r_pal,
        &mut c_pal,
        tape.iter().copied(),
        PpuDiffOptions::default(),
    )
    .expect_err("palette mutation must fail");
    assert!(matches!(
        err,
        RunError::Observation(
            Position { input: 2, .. },
            PpuObserveError::Mismatch(PpuMismatch::PaletteRam {
                index: 1,
                expected: 0x16,
                ..
            })
        )
    ));

    // 4. OAM slot mutation on frame 5.
    let mut r_oam = SyntheticPpuOracle::new(
        session_at_title(),
        NES_PALETTE,
        PpuFault::MutateOamSlot {
            frame: 5,
            slot: 2,
            entry: [80, 0xAA, 0x01, 120],
        },
    );
    let mut c_oam = GameSessionCandidate::new(session_at_title());
    let err = verify_ppu_state(
        &mut r_oam,
        &mut c_oam,
        tape.iter().copied(),
        PpuDiffOptions::default(),
    )
    .expect_err("OAM mutation must fail");
    assert!(matches!(
        err,
        RunError::Observation(
            Position { input: 5, .. },
            PpuObserveError::Mismatch(PpuMismatch::OamEntry {
                slot: 2,
                expected: [80, 0xAA, 0x01, 120],
                ..
            })
        )
    ));

    // 5. Swapped OAM slots fail under ExactSlots, but pass under VisibleCanonical!
    let mut r_swap_strict = SyntheticPpuOracle::new(
        session_at_title(),
        NES_PALETTE,
        PpuFault::SwapOamSlots {
            frame: 2,
            a: 1,
            b: 2,
        },
    );
    let mut c_swap_strict = GameSessionCandidate::new(session_at_title());
    assert!(
        verify_ppu_state(
            &mut r_swap_strict,
            &mut c_swap_strict,
            tape.iter().copied(),
            PpuDiffOptions {
                oam: OamCompareMode::ExactSlots,
                ..PpuDiffOptions::default()
            },
        )
        .is_err()
    );
    let mut r_swap_canon = SyntheticPpuOracle::new(
        session_at_title(),
        NES_PALETTE,
        PpuFault::SwapOamSlots {
            frame: 2,
            a: 1,
            b: 2,
        },
    );
    let mut c_swap_canon = GameSessionCandidate::new(session_at_title());
    verify_ppu_state(
        &mut r_swap_canon,
        &mut c_swap_canon,
        tape.iter().copied(),
        PpuDiffOptions {
            oam: OamCompareMode::VisibleCanonical,
            ..PpuDiffOptions::default()
        },
    )
    .expect("canonical visible OAM ignores pure slot permutation");

    // 6. Extra MMC3 scanline band mutation caught on frame 2.
    let mut r_band = SyntheticPpuOracle::new(
        session_at_title(),
        NES_PALETTE,
        PpuFault::AddBand {
            frame: 2,
            band: ScanlineBand {
                start_y: 32,
                chr_slots: [0; 8],
                scroll_x: 0,
                scroll_y: 0,
                ppu_ctrl: 0x88,
            },
        },
    );
    let mut c_band = GameSessionCandidate::new(session_at_title());
    let err = verify_ppu_state(
        &mut r_band,
        &mut c_band,
        tape.iter().copied(),
        PpuDiffOptions::default(),
    )
    .expect_err("extra scanline band must fail");
    assert!(matches!(
        err,
        RunError::Observation(
            Position { input: 2, .. },
            PpuObserveError::Mismatch(PpuMismatch::ScanlineBandCount {
                expected: 1,
                actual: 0,
            })
        )
    ));

    // 7. ActiveOnly nametable scope ignores untouched inactive nametable 1 on Title (ppu_ctrl=0x88, scroll_x=0).
    let mut r_inactive_nt = SyntheticPpuOracle::new(
        session_at_title(),
        NES_PALETTE,
        PpuFault::MutateTile {
            frame: 2,
            nt: 1,
            col: 5,
            row: 5,
            tile: 0x77,
        },
    );
    let mut c_inactive_nt = GameSessionCandidate::new(session_at_title());
    verify_ppu_state(
        &mut r_inactive_nt,
        &mut c_inactive_nt,
        tape.iter().copied(),
        PpuDiffOptions {
            nametables: NametableScope::ActiveOnly,
            ..PpuDiffOptions::default()
        },
    )
    .expect("ActiveOnly ignores inactive nametable when scroll_x == 0");
}

#[test]
fn negative_controls_catch_single_indexed_pixel_corrupt_index_and_rgb24_diff() {
    let tape = [Pad::EMPTY; 4];

    // 1. Single 6-bit pixel mutation at (100, 50) on frame 3.
    let mut r_px = SyntheticPpuOracle::new(
        session_at_title(),
        NES_PALETTE,
        PpuFault::MutateIndexedPixel {
            frame: 3,
            x: 100,
            y: 50,
            value: 0x26,
        },
    );
    let mut c_px = GameSessionCandidate::new(session_at_title());
    let err = verify_indexed_frames(
        &mut r_px,
        &mut c_px,
        tape.iter().copied(),
        IndexedFrame::full_region(),
    )
    .expect_err("single pixel mutation must fail indexed verification");
    assert!(matches!(
        err,
        RunError::Observation(
            Position { input: 3, .. },
            IndexedObserveError::Mismatch {
                first: IndexedPixelMismatch {
                    x: 100,
                    y: 50,
                    expected: 0x26,
                    ..
                },
                mismatch_count: 1,
                ..
            }
        )
    ));

    // 2. Out-of-range color index (> 0x3F) fails closed.
    let mut r_bad = SyntheticPpuOracle::new(
        session_at_title(),
        NES_PALETTE,
        PpuFault::CorruptIndexedColor {
            frame: 2,
            pixel: 42,
            value: 0x40,
        },
    );
    let mut c_bad = GameSessionCandidate::new(session_at_title());
    let err = verify_indexed_frames(
        &mut r_bad,
        &mut c_bad,
        tape.iter().copied(),
        IndexedFrame::full_region(),
    )
    .expect_err("out-of-range 2C02 color index must fail closed");
    assert_eq!(
        err,
        RunError::Observation(
            Position {
                input: 2,
                reference: 2,
                candidate: 2,
            },
            IndexedObserveError::InvalidReferenceFrame(IndexedFrameError::InvalidColorIndex {
                pixel: 42,
                value: 0x40,
            })
        )
    );

    // 3. Same single-pixel mutation is caught by RGB24 `verify_video_frames` at exact (100, 50).
    let mut r_rgb = SyntheticPpuOracle::new(
        session_at_title(),
        NES_PALETTE,
        PpuFault::MutateIndexedPixel {
            frame: 3,
            x: 100,
            y: 50,
            value: 0x26,
        },
    );
    let mut c_rgb = GameSessionCandidate::new(session_at_title());
    let err = verify_video_frames(
        &mut r_rgb,
        &mut c_rgb,
        tape.iter().copied(),
        Region {
            x: 80,
            y: 40,
            width: 40,
            height: 20,
        },
    )
    .expect_err("single pixel mutation inside region must fail RGB24 verification");
    assert!(matches!(
        err,
        RunError::Observation(
            Position { input: 3, .. },
            VideoObserveError::Mismatch(PixelMismatch { x: 100, y: 50, .. })
        )
    ));

    // 4. Side-by-side P6 PPM diff highlights the single mutated pixel in bright magenta (#FF00FF).
    let mut base_idx = [0x0Fu8; NES_PIXEL_COUNT];
    let mut mut_idx = base_idx;
    mut_idx[50 * NES_WIDTH + 100] = 0x26;
    let a = IndexedFrame::from_slice(&base_idx).unwrap();
    let b = IndexedFrame::from_slice(&mut_idx).unwrap();
    let ppm = a.render_diff_ppm(&b, &NES_PALETTE);
    let header = b"P6\n768 240\n255\n";
    assert!(ppm.starts_with(header));
    assert_eq!(ppm.len(), header.len() + 768 * 240 * 3);
    // Diff panel is the third 256-px column (x = 512 + 100 = 612, y = 50).
    let off = header.len() + (50 * 768 + 612) * 3;
    assert_eq!(&ppm[off..off + 3], &[0xFF, 0x00, 0xFF]);
    // Unchanged neighbor pixel (611, 50) is dimmed grayscale (0, 0, 0 for black $0F).
    let off_same = header.len() + (50 * 768 + 611) * 3;
    assert_eq!(&ppm[off_same..off_same + 3], &[0x00, 0x00, 0x00]);
    base_idx[0] = 0x30;
    let _ = base_idx;
}

#[test]
fn ppu2c02_render_indexed_matches_render_with_palette_byte_for_byte() {
    let session = session_at_title();
    let ppu = session.compose_ppu().expect("title composes");
    let chr = &session.league().chr_banks;
    let indexed = IndexedFrame::from_ppu(&ppu, chr);
    let mut fb = FrameBuffer::new();
    ppu.render(&mut fb, chr);
    assert_eq!(fb.as_rgb24(), indexed.to_rgb24(&NES_PALETTE).as_slice());

    // Custom palette produces identical bytes via both paths.
    let mut custom = NES_PALETTE;
    custom[0x0F] = [0x01, 0x02, 0x03];
    let mut fb2 = FrameBuffer::new();
    ppu.render_with_palette(&mut fb2, chr, &custom);
    assert_eq!(fb2.as_rgb24(), indexed.to_rgb24(&custom).as_slice());

    // Palette RAM normalization mirrors sprite $3F10/$14/$18/$1C to BG $3F00/$04/$08/$0C
    // without collapsing distinct BG entries $3F04/$3F08/$3F0C into $3F00.
    let mut snap_a = PpuSnapshot::from(&ppu);
    let mut snap_b = snap_a.clone();
    snap_a.palette_ram[0x04] = 0x11;
    snap_b.palette_ram[0x04] = 0x22;
    assert!(
        snap_a
            .first_mismatch(&snap_b, PpuDiffOptions::default())
            .is_some(),
        "$3F04 mismatch must not be hidden by palette normalization"
    );
    snap_b.palette_ram[0x04] = 0x11;
    snap_b.palette_ram[0x14] = 0x3F; // $3F14 mirrors $3F04 on 2C02 hardware
    assert_eq!(
        snap_a.first_mismatch(&snap_b, PpuDiffOptions::default()),
        None,
        "$3F14 sprite mirror of $3F04 must normalize to $3F04"
    );
}
