//! 1:1 retail 2C02 PPU screen compositors for Title, Main Menu, Preseason Mode,
//! 28-Team Select, Coin Toss Stadium, On-Field Football (with MMC3 scanline HUD
//! split and 8×16 player sprites), and 2×4 Playbook.
//!
//! Invoked automatically when `LeagueData::retail` and 128 KiB `chr_banks` are
//! mounted from `packs/base/`.

mod match_screens;

pub use match_screens::{compose_retail_match, render_retail_match};

use crate::game::GameSession;
use crate::ppu2c02::Ppu2C02;
use crate::retail::RetailPresentation;

/// 3-layer clipped parallax starfield OAM placements on the retail Title Screen:
/// `(oam_slot, y, tile, attr, base_x, vel_8_8)` with signed initial X (off-screen
/// left stars scroll into view at `x >= 0`) and exact 8.8 fixed-point velocities
/// (`0x70`, `0x50`, `0x30` = `7/16`, `5/16`, `3/16` px/frame).
const TITLE_STARFIELD: [(usize, u8, u8, u8, i32, i32); 23] = [
    (1, 0x30, 0xED, 0x23, 0x04, 0x70),
    (2, 0x70, 0xED, 0x20, 0x54, 0x70),
    (3, 0x98, 0xED, 0x23, 0x7C, 0x70),
    (4, 0x50, 0xED, 0x23, 0xA4, 0x70),
    (5, 0xA0, 0xED, 0x23, 0xD4, 0x70),
    (6, 0x80, 0xED, 0x20, 0xF4, 0x70),
    (7, 0x12, 0xAC, 0x22, -60, 0x50),
    (8, 0x82, 0xE8, 0x20, -60, 0x50),
    (9, 0x22, 0xE8, 0x21, -36, 0x50),
    (10, 0x42, 0xE8, 0x23, -20, 0x50),
    (11, 0x5A, 0xE8, 0x21, -4, 0x50),
    (12, 0x72, 0xE8, 0x23, 0x5C, 0x50),
    (13, 0x2A, 0xE8, 0x21, 0x7C, 0x50),
    (14, 0x5A, 0xE8, 0x20, 0x9C, 0x50),
    (15, 0x7A, 0xE8, 0x21, 0xB4, 0x50),
    (20, 0x7C, 0xAC, 0x23, -28, 0x30),
    (21, 0x5C, 0xE8, 0x20, -4, 0x30),
    (22, 0x74, 0xAC, 0x22, 0x1C, 0x30),
    (23, 0xC4, 0xE8, 0x23, 0x3C, 0x30),
    (24, 0x8C, 0xAC, 0x22, 0x4C, 0x30),
    (25, 0xA4, 0xE8, 0x21, 0x5C, 0x30),
    (26, 0x54, 0xAC, 0x22, 0x6C, 0x30),
    (27, 0xB4, 0xAC, 0x22, 0x74, 0x30),
];

/// Writes an ASCII string into nametable `nt` (`' '` -> `0x00`, `'-'` -> `0x3B`
/// hyphen tile in retail font banks `24..25` / `32..33`).
pub(super) fn put_menu_text(ppu: &mut Ppu2C02, nt: usize, col: usize, row: usize, text: &str) {
    for (i, b) in text.bytes().enumerate() {
        let c = col + i;
        if c >= 32 {
            break;
        }
        let tile = match b {
            b' ' => 0x00,
            b'-' => 0x3B,
            other => other,
        };
        ppu.set_tile(nt, c, row, tile);
    }
}

/// Writes raw CHR tile bytes into nametable `nt` (`0x20` -> `0x00`).
fn put_raw_tiles(ppu: &mut Ppu2C02, nt: usize, col: usize, row: usize, tiles: &[u8]) {
    for (i, &b) in tiles.iter().enumerate() {
        let c = col + i;
        if c >= 32 {
            break;
        }
        ppu.set_tile(nt, c, row, if b == 0x20 { 0x00 } else { b });
    }
}

/// Draws a retail Bank 32 rounded white menu frame (`0x08..0x0F`) at `(c0, r0)` of size `(w, h)`.
fn draw_retail_box(ppu: &mut Ppu2C02, nt: usize, c0: usize, r0: usize, w: usize, h: usize) {
    if w < 2 || h < 2 {
        return;
    }
    let c1 = c0 + w - 1;
    let r1 = r0 + h - 1;
    ppu.set_tile(nt, c0, r0, 0x08);
    ppu.set_tile(nt, c1, r0, 0x09);
    ppu.set_tile(nt, c0, r1, 0x0A);
    ppu.set_tile(nt, c1, r1, 0x0B);
    for c in (c0 + 1)..c1 {
        ppu.set_tile(nt, c, r0, 0x0D);
        ppu.set_tile(nt, c, r1, 0x0F);
    }
    for r in (r0 + 1)..r1 {
        ppu.set_tile(nt, c0, r, 0x0C);
        ppu.set_tile(nt, c1, r, 0x0E);
        for c in (c0 + 1)..c1 {
            ppu.set_tile(nt, c, r, 0x00);
        }
    }
}

/// Composes the retail Title Screen [`Ppu2C02`] hardware state.
#[must_use]
pub fn compose_retail_title(session: &GameSession, retail: &RetailPresentation) -> Ppu2C02 {
    let mut ppu = Ppu2C02::new();
    ppu.ppu_ctrl = 0x88;
    ppu.scroll_y = 0xFF; // 2C02 negative 1-scanline scroll aligning Title BG with OAM stars
    ppu.chr_slots = [24, 25, 118, 119, 0, 0, 51, 79];
    let title_frames = session.startup().title_frames().unwrap_or(0);
    if title_frames >= 4 {
        ppu.palette_ram[..16].copy_from_slice(&retail.palettes.title_bg);
        // Sprite palettes 0 and 1 alternate 10-frame twinkle fades on a 231-frame cycle
        // starting at Title frame 15 (`sp_pal1`: 0..40, `sp_pal0`: 110..160).
        const PAL0_PULSE: [(u8, u8, u8); 5] = [
            (0x01, 0x11, 0x10),
            (0x0F, 0x01, 0x00),
            (0x0F, 0x0F, 0x0F),
            (0x0F, 0x01, 0x00),
            (0x01, 0x11, 0x10),
        ];
        const PAL1_PULSE: [(u8, u8); 4] = [(0x05, 0x16), (0x0F, 0x06), (0x0F, 0x0F), (0x05, 0x16)];
        let (mut p0_1, mut p0_2, mut p0_3) = (0x11u8, 0x21u8, 0x30u8);
        let (mut p1_lo, mut p1_hi) = (0x15u8, 0x26u8);
        if title_frames >= 15 {
            let phase = (title_frames - 15) % 231;
            if phase < 40 {
                (p1_lo, p1_hi) = PAL1_PULSE[(phase / 10) as usize];
            } else if (110..160).contains(&phase) {
                (p0_1, p0_2, p0_3) = PAL0_PULSE[((phase - 110) / 10) as usize];
            }
        }
        ppu.palette_ram[16..32].copy_from_slice(&[
            0x0F, p0_1, p0_2, p0_3, 0x0F, p1_lo, 0x30, p1_hi, 0x0F, 0x30, 0x17, 0x27, 0x0F, 0x1C,
            0x2C, 0x30,
        ]);
    }
    ppu.clear_nametable(0, 0x00);

    // 15 x 4x4 metatile Title emblem blocks from Bank 11 (`0x16462`)
    const TITLE_BLOCK_POS: [(usize, usize); 15] = [
        (1, 1),
        (2, 1),
        (3, 1),
        (4, 1),
        (5, 1),
        (1, 2),
        (2, 2),
        (3, 2),
        (4, 2),
        (5, 2),
        (6, 2),
        (2, 3),
        (3, 3),
        (4, 3),
        (5, 3),
    ];
    for (blk, &(cb, rb)) in retail.title_logo_blocks.iter().zip(TITLE_BLOCK_POS.iter()) {
        for dr in 0..4 {
            for dc in 0..4 {
                ppu.set_tile(0, cb * 4 + dc, rb * 4 + dr, blk.tiles[dr * 4 + dc]);
            }
        }
        ppu.nametables[0][960 + rb * 8 + cb] = blk.attr;
    }
    if retail.title_logo_blocks.len() >= 15 {
        ppu.set_tile(0, 24, 15, 0xEF);
        ppu.set_tile(0, 25, 15, 0xFA);
        ppu.nametables[0][960 + 3 * 8 + 6] = 0xAA;
    }

    // Start prompt at row 18 col 7 (appears on Title frame 2 and stays solid)
    if title_frames >= 2 {
        put_raw_tiles(&mut ppu, 0, 7, 18, &retail.title_start_bytes);
    }

    // Extracted retail copyright & license lines (exact columns 5, 11, 5 on rows 22, 24, 25)
    put_menu_text(&mut ppu, 0, 5, 22, &retail.title_copyright);
    put_menu_text(&mut ppu, 0, 11, 24, &retail.title_licensed_by);
    put_menu_text(&mut ppu, 0, 5, 25, &retail.title_licensee);

    // 3-layer clipped parallax starfield OAM (appears on Title frame 4, tick = title_frames - 3)
    if title_frames >= 4 {
        let tick = i64::from(title_frames - 3);
        for &(slot, sy, tile, attr, base_x, vel) in &TITLE_STARFIELD {
            let x = i64::from(base_x) + ((tick * i64::from(vel)) >> 8);
            if (0..=0xFF).contains(&x) {
                ppu.put_sprite(slot, x as u8, sy, tile, attr);
            }
        }
    }

    ppu
}

/// Composes the shared retail Main Menu backdrop (used by Main Menu & Preseason Mode).
fn build_main_menu_ppu(
    session: &GameSession,
    retail: &RetailPresentation,
    cursor_pos: Option<(u8, u8)>,
) -> Ppu2C02 {
    let mut ppu = Ppu2C02::new();
    ppu.ppu_ctrl = 0x89; // NT1 active
    ppu.scroll_y = 0xFF; // 2C02 negative 1-scanline scroll aligning BG with OAM sprites
    ppu.chr_slots = [32, 33, 26, 27, 15, 29, 51, 79];
    ppu.palette_ram[..16].copy_from_slice(&retail.palettes.menu_bg);
    ppu.palette_ram[16..32].copy_from_slice(&retail.palettes.menu_sp);
    ppu.clear_nametable(1, 0x00);

    // Top 2x2 big header (brand line at col 8 row 2, subtitle line at col 4 row 4)
    retail.put_big_text(&mut ppu, 1, 8, 2, &retail.menu_brand);
    retail.put_big_text(&mut ppu, 1, 4, 4, &retail.menu_subtitle);
    ppu.nametables[1][960 + 2..960 + 5].copy_from_slice(&retail.menu_header_attrs);

    // Rounded menu box at cols 4..=18, rows 8..=18
    draw_retail_box(&mut ppu, 1, 4, 8, 15, 11);
    put_menu_text(&mut ppu, 1, 5, 8, &retail.menu_box_header);
    for (i, label) in retail.main_menu_rows.iter().take(4).enumerate() {
        put_menu_text(&mut ppu, 1, 6, 10 + i * 2, label);
    }

    // Cursor sprite at OAM slot 0 (`tile 0x00`)
    if let Some((cx, cy)) = cursor_pos {
        ppu.put_sprite(0, cx, cy, 0x00, 0x00);
    }

    // Right-side retail crest shield (10 x 7 OAM grid from Bank 17 `0x23EC9`)
    let mut slot = 2usize;
    for (i, &[attr, tile]) in retail.menu_shield_oam.iter().take(70).enumerate() {
        if attr == 0x80 || slot >= 64 {
            continue;
        }
        let col = (i % 7) as u8;
        let row = (i / 7) as u8;
        ppu.put_sprite(slot, 176 + col * 8, 64 + row * 8, tile, attr);
        slot += 1;
    }

    let _ = session;
    ppu
}

/// Composes the retail Main Menu [`Ppu2C02`] hardware state.
#[must_use]
pub fn compose_retail_main_menu(session: &GameSession, retail: &RetailPresentation) -> Ppu2C02 {
    let cursor = session
        .startup()
        .cursor()
        .filter(|c| !c.is_exited())
        .map(|c| (40u8, c.sprite_y()));
    build_main_menu_ppu(session, retail, cursor)
}

/// Composes the retail Preseason Mode overlapping 6-row sub-menu [`Ppu2C02`] state.
#[must_use]
pub fn compose_retail_preseason_mode(
    session: &GameSession,
    retail: &RetailPresentation,
    cursor_idx: u8,
) -> Ppu2C02 {
    let row_y = 96u8.saturating_add((cursor_idx % 6).saturating_mul(16));
    let mut ppu = build_main_menu_ppu(session, retail, Some((48, row_y)));
    draw_retail_box(&mut ppu, 1, 5, 10, 15, 15);
    if let Some(hdr) = retail.main_menu_rows.first() {
        put_menu_text(&mut ppu, 1, 6, 10, hdr);
    }
    for (i, label) in retail.preseason_modes.iter().take(6).enumerate() {
        put_menu_text(&mut ppu, 1, 7, 12 + i * 2, label);
    }
    ppu
}

/// Composes the retail 28-Team Select grid [`Ppu2C02`] state with all 28
/// extracted helmets, BG palettes, and OAM stripe/logo overlays.
#[must_use]
pub fn compose_retail_team_select(
    retail: &RetailPresentation,
    away_idx: usize,
    home_idx: usize,
    picking_home: bool,
) -> Ppu2C02 {
    let mut ppu = Ppu2C02::new();
    ppu.ppu_ctrl = 0x88;
    ppu.scroll_y = 0xFF; // 2C02 negative 1-scanline scroll matching retail Team Select
    ppu.chr_slots = [24, 25, 122, 123, 15, 29, 122, 123];
    ppu.palette_ram[..16].copy_from_slice(&retail.palettes.team_select_bg);
    ppu.palette_ram[16..32].copy_from_slice(&retail.palettes.team_select_sp);
    ppu.clear_nametable(0, 0x00);

    // Top row: `PRESEASON` (col 2) + `SELECT TEAM` (col 18, gold pal 2)
    put_menu_text(&mut ppu, 0, 2, 2, &retail.team_select_left);
    put_menu_text(&mut ppu, 0, 18, 2, &retail.team_select_right);
    ppu.fill_attr_rect(0, 18, 2, 12, 2, 2);

    // Conference banners (Conference 1 at row 4, Conference 2 at row 16)
    put_raw_tiles(&mut ppu, 0, 10, 4, &retail.conf1_banner);
    put_raw_tiles(&mut ppu, 0, 10, 16, &retail.conf2_banner);

    // 28 teams in authentic 3-column division layout:
    // Conference 1 = 5 / 4 / 5, Conference 2 = 5 / 5 / 4 (`cols 2, 12, 22`)
    let mut sp_slot = 4usize;
    let mut p1_pos: Option<(u8, u8)> = None;
    let mut p2_pos: Option<(u8, u8)> = None;
    for conf in 0..2usize {
        let base_row = if conf == 0 { 6usize } else { 18usize };
        let base_team = conf * 14;
        let col_specs: [(usize, usize, usize); 3] = if conf == 0 {
            [(0, 5, 2), (5, 4, 12), (9, 5, 22)]
        } else {
            [(0, 5, 2), (5, 5, 12), (10, 4, 22)]
        };
        for (offset, count, col_x) in col_specs {
            for r in 0..count {
                let idx = base_team + offset + r;
                let row = base_row + r * 2;
                if let Some(h) = retail.team_helmets.get(idx) {
                    ppu.set_tile(0, col_x, row, h.tiles[0]);
                    ppu.set_tile(0, col_x + 1, row, h.tiles[1]);
                    ppu.set_tile(0, col_x, row + 1, h.tiles[2]);
                    ppu.set_tile(0, col_x + 1, row + 1, h.tiles[3]);
                    ppu.set_attr_cell(0, col_x, row, h.bg_pal);

                    let px = (col_x * 8) as u8;
                    let py = (row * 8) as u8;
                    for &[dy, tile, attr, dx] in &h.overlays {
                        if sp_slot < 64 {
                            ppu.put_sprite(
                                sp_slot,
                                px.wrapping_add(dx),
                                py.wrapping_add(dy),
                                tile,
                                attr,
                            );
                            sp_slot += 1;
                        }
                    }
                }
                if let Some(abbr) = retail.team_abbrs.get(idx) {
                    put_menu_text(&mut ppu, 0, col_x + 3, row + 1, abbr);
                }
                if idx == away_idx {
                    p1_pos = Some((((col_x + 1) * 8) as u8, ((row + 1) * 8) as u8));
                }
                if picking_home && idx == home_idx {
                    p2_pos = Some((((col_x + 1) * 8) as u8, ((row + 1) * 8) as u8));
                }
            }
        }
    }
    if let Some((px, py)) = p1_pos {
        ppu.put_sprite(0, px, py, 0x27, 0x02);
        ppu.put_sprite(1, px.saturating_add(8), py, 0x2F, 0x02);
    }
    if let Some((px, py)) = p2_pos {
        ppu.put_sprite(2, px, py, 0x2C, 0x02);
        ppu.put_sprite(3, px.saturating_add(8), py, 0x2D, 0x02);
    }

    ppu
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::{ControlMode, MatchState, TeamSide};
    use crate::league::LeagueData;
    use crate::pad::Pad;
    use crate::retail::{
        RetailBlock4x4, RetailHelmet, RetailNsfTracks, RetailPalettes, RetailPresentation,
    };
    use crate::start::StartupCondition;

    fn sample_retail() -> RetailPresentation {
        RetailPresentation {
            team_abbrs: (0..30).map(|i| format!("T{i:02}")).collect(),
            team_cities: (0..28).map(|i| format!("CITY{i}")).collect(),
            team_mascots: (0..30).map(|i| format!("CLUB{i}")).collect(),
            big_font_top: [0x41; 128],
            big_font_bot: [0x42; 128],
            palettes: RetailPalettes {
                title_bg: [0x0F; 16],
                menu_bg: [0x11; 16],
                menu_sp: [0x11; 16],
                team_select_bg: [0x11; 16],
                team_select_sp: [0x11; 16],
                coin_toss_bg: [0x21; 16],
                field_bg: [0x1A; 16],
                playbook_bg: [0x1A; 16],
                playbook_sp: [0x1A; 16],
            },
            menu_shield_oam: vec![[0x80, 0x00]; 70],
            team_helmets: vec![
                RetailHelmet {
                    tiles: [1, 2, 3, 4],
                    bg_pal: 0,
                    overlays: Vec::new(),
                };
                28
            ],
            title_start_bytes: b"PUSH START".to_vec(),
            title_copyright: "SYNTHETIC".to_owned(),
            title_licensee: "CLEAN ROOM".to_owned(),
            title_licensed_by: "MIT".to_owned(),
            title_logo_blocks: vec![
                RetailBlock4x4 {
                    tiles: [1; 16],
                    attr: 0,
                };
                15
            ],
            menu_brand: "AUDIB".to_owned(),
            menu_subtitle: "FOOTBALL  ".to_owned(),
            menu_header_attrs: [0x55; 3],
            menu_box_header: "1991 LG ".to_owned(),
            main_menu_rows: vec![
                "PRESEASON".to_owned(),
                "SEASON GAME".to_owned(),
                "ALL-STAR".to_owned(),
                "TEAM DATA".to_owned(),
            ],
            preseason_modes: vec![
                "MAN VS COM".to_owned(),
                "MAN VS MAN".to_owned(),
                "MAN VS COA".to_owned(),
                "COA VS COM".to_owned(),
                "COA VS COA".to_owned(),
                "COM VS COM".to_owned(),
            ],
            team_select_left: "PRESEASON".to_owned(),
            team_select_right: "SELECT TEAM".to_owned(),
            conf1_banner: b"CONF 1".to_vec(),
            conf2_banner: b"CONF 2".to_vec(),
            stadium_blocks: vec![
                RetailBlock4x4 {
                    tiles: [2; 16],
                    attr: 0,
                };
                10
            ],
            midfield_50_blocks: vec![
                RetailBlock4x4 {
                    tiles: [3; 16],
                    attr: 0,
                };
                6
            ],
            nsf_tracks: RetailNsfTracks {
                title: 19,
                menu: 33,
                play_call: 29,
                on_field: 32,
                touchdown: 34,
                turnover: 36,
                halftime: 39,
                post_game: 35,
            },
        }
    }

    #[test]
    fn title_fade_in_starfield_spawn_and_231_frame_twinkle_schedule() {
        let mut league = LeagueData::minimal_default();
        league.chr_banks = vec![0u8; 128 * crate::ppu2c02::CHR_1K_BYTES];
        league.retail = Some(sample_retail());
        let mut session = GameSession::new(league, StartupCondition::ValidExisting);
        // Advance to Title frame 0 (PowerOn 5 + Boot 14 + Intro 5 + skip + IntroToTitle 3 = 28).
        for _ in 0..24 {
            session.step(Pad::EMPTY);
        }
        session.step(Pad::START);
        for _ in 0..3 {
            session.step(Pad::EMPTY);
        }
        assert_eq!(session.startup().title_frames(), Some(0));
        // Frame 0: black palette, no start prompt, no stars.
        let p0 = session.compose_ppu().expect("title composes");
        assert_eq!(p0.palette_ram[17..20], [0x0F, 0x0F, 0x0F]);
        assert_eq!(p0.oam[4], 0xFF);
        assert_eq!(p0.nametables[0][18 * 32 + 7], 0x00);

        // Frame 2: start prompt appears while palette/stars stay hidden.
        session.step(Pad::EMPTY);
        session.step(Pad::EMPTY);
        assert_eq!(session.startup().title_frames(), Some(2));
        let p2 = session.compose_ppu().expect("title composes");
        assert_eq!(p2.nametables[0][18 * 32 + 7], b'P');
        assert_eq!(p2.oam[4], 0xFF);

        // Frame 4: palette lights up and initial 16 positive-X stars appear, slot 11 still off-screen left.
        session.step(Pad::EMPTY);
        session.step(Pad::EMPTY);
        assert_eq!(session.startup().title_frames(), Some(4));
        let p4 = session.compose_ppu().expect("title composes");
        assert_eq!(p4.palette_ram[21], 0x15);
        assert_eq!(p4.palette_ram[23], 0x26);
        assert_eq!(p4.oam[4], 0x30); // slot 1 visible
        assert_eq!(p4.oam[11 * 4], 0xFF); // slot 11 starts at -4

        // Advance to Title frame 16 (slot 11 scrolls onto screen at x=0, sp_pal1 dims to 05/16).
        for _ in 0..12 {
            session.step(Pad::EMPTY);
        }
        assert_eq!(session.startup().title_frames(), Some(16));
        let p16 = session.compose_ppu().expect("title composes");
        assert_eq!(p16.palette_ram[21], 0x05);
        assert_eq!(p16.palette_ram[23], 0x16);
        assert_eq!(p16.oam[11 * 4], 0x5A);
        assert_eq!(p16.oam[11 * 4 + 3], 0x00);

        // Advance to Title frame 125: sp_pal0 dims to [01, 11, 10] while sp_pal1 is restored.
        for _ in 0..109 {
            session.step(Pad::EMPTY);
        }
        assert_eq!(session.startup().title_frames(), Some(125));
        let p125 = session.compose_ppu().expect("title composes");
        assert_eq!(p125.palette_ram[17..20], [0x01, 0x11, 0x10]);
        assert_eq!(p125.palette_ram[21], 0x15);

        // Advance to Title frame 246 (15 + 231): full 231-frame cycle wraps and sp_pal1 dims again.
        for _ in 0..121 {
            session.step(Pad::EMPTY);
        }
        assert_eq!(session.startup().title_frames(), Some(246));
        let p246 = session.compose_ppu().expect("title composes");
        assert_eq!(p246.palette_ram[17..20], [0x11, 0x21, 0x30]);
        assert_eq!(p246.palette_ram[21], 0x05);
        assert_eq!(p246.palette_ram[23], 0x16);
    }

    #[test]
    fn preseason_six_modes_and_coin_toss_uniform_palette_order() {
        let retail = sample_retail();
        let league = LeagueData::minimal_default();
        let away = league.teams[0].clone();
        let home = league.teams[1].clone();

        // CoachAway calls plays for Away, displays (COA)/(COM), and does not directly steer on-field.
        assert!(ControlMode::CoachAway.calls_plays(TeamSide::Away));
        assert!(!ControlMode::CoachAway.is_human(TeamSide::Away));
        assert_eq!(ControlMode::CoachAway.side_tag(TeamSide::Away), "(COA)");
        assert_eq!(ControlMode::CoachAway.side_tag(TeamSide::Home), "(COM)");

        let ms = MatchState::new(
            &league,
            away.clone(),
            home.clone(),
            ControlMode::CoachAway,
            0,
        );
        let ppu = compose_retail_match(&ms, &retail).expect("coin toss composes");
        // 1P uses `uniform.home` (`[0x0F, pants, 0x36/skin, jersey]`), 2P uses `uniform.away`.
        assert_eq!(
            &ppu.palette_ram[16..28],
            &[
                0x0F,
                away.uniform.home.pants,
                0x36,
                away.uniform.home.jersey,
                0x0F,
                away.uniform.home.pants,
                away.uniform.home.skin,
                away.uniform.home.jersey,
                0x0F,
                home.uniform.away.pants,
                0x36,
                home.uniform.away.jersey,
            ]
        );
        // Bottom row of Coin Toss shows `(COA)` and `(COM)`.
        assert_eq!(ppu.nametables[0][22 * 32 + 7], b'C');
        assert_eq!(ppu.nametables[0][22 * 32 + 8], b'O');
        assert_eq!(ppu.nametables[0][22 * 32 + 9], b'A');
    }
}
