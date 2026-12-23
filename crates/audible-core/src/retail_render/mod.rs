//! 1:1 retail 2C02 PPU screen compositors for Title, Main Menu, Preseason Mode,
//! 28-Team Select, Coin Toss Stadium, On-Field Football (with MMC3 scanline HUD
//! split and 8×16 player sprites), and 2×4 Playbook.
//!
//! Invoked automatically when `LeagueData::retail` and 128 KiB `chr_banks` are
//! mounted from `packs/base/`.

mod match_screens;

pub use match_screens::render_retail_match;

use crate::game::GameSession;
use crate::ppu::FrameBuffer;
use crate::ppu2c02::Ppu2C02;
use crate::retail::RetailPresentation;

/// Twinkling title screen star OAM placements `(x, y, tile, attr)` matching 2C02 layout.
const TITLE_STARS: [(u8, u8, u8, u8); 14] = [
    (10, 48, 0xED, 0x23),
    (90, 112, 0xED, 0x20),
    (130, 152, 0xED, 0x23),
    (170, 80, 0xED, 0x23),
    (218, 160, 0xED, 0x23),
    (250, 128, 0xED, 0x20),
    (30, 116, 0xAC, 0x22),
    (62, 196, 0xE8, 0x23),
    (78, 140, 0xAC, 0x22),
    (94, 164, 0xE8, 0x21),
    (110, 84, 0xAC, 0x22),
    (128, 42, 0xE8, 0x21),
    (160, 90, 0xE8, 0x20),
    (184, 122, 0xE8, 0x21),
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

/// Renders the retail Title Screen through `Ppu2C02`.
pub fn render_retail_title(
    session: &GameSession,
    retail: &RetailPresentation,
    fb: &mut FrameBuffer,
) {
    let mut ppu = Ppu2C02::new();
    ppu.ppu_ctrl = 0x88;
    ppu.chr_slots = [24, 25, 118, 119, 0, 0, 51, 79];
    ppu.palette_ram[..16].copy_from_slice(&retail.palettes.title_bg);
    ppu.palette_ram[16..32].copy_from_slice(&[
        0x0F, 0x11, 0x21, 0x30, 0x0F, 0x05, 0x30, 0x16, 0x0F, 0x30, 0x17, 0x27, 0x0F, 0x1C, 0x2C,
        0x30,
    ]);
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

    // Blinking start prompt at row 18 col 7
    if (session.frame() % 48) < 36 {
        put_raw_tiles(&mut ppu, 0, 7, 18, &retail.title_start_bytes);
    }

    // Extracted retail copyright & license lines (rows 22, 24, 25)
    let c_col = (32usize.saturating_sub(retail.title_copyright.len())) / 2;
    put_menu_text(&mut ppu, 0, c_col, 22, &retail.title_copyright);
    let lb_col = (32usize.saturating_sub(retail.title_licensed_by.len())) / 2;
    put_menu_text(&mut ppu, 0, lb_col, 24, &retail.title_licensed_by);
    let li_col = (32usize.saturating_sub(retail.title_licensee.len())) / 2;
    put_menu_text(&mut ppu, 0, li_col, 25, &retail.title_licensee);

    // Twinkling stars OAM
    for (idx, &(sx, sy, tile, attr)) in TITLE_STARS.iter().enumerate() {
        let visible = !(session.frame() / 8 + idx as u64).is_multiple_of(5);
        if visible {
            ppu.put_sprite(idx + 1, sx, sy, tile, attr);
        }
    }

    ppu.render(fb, &session.league().chr_banks);
}

/// Composes the shared retail Main Menu backdrop (used by Main Menu & Preseason Mode).
fn build_main_menu_ppu(
    session: &GameSession,
    retail: &RetailPresentation,
    cursor_pos: Option<(u8, u8)>,
) -> Ppu2C02 {
    let mut ppu = Ppu2C02::new();
    ppu.ppu_ctrl = 0x89; // NT1 active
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

/// Renders the retail Main Menu through `Ppu2C02`.
pub fn render_retail_main_menu(
    session: &GameSession,
    retail: &RetailPresentation,
    fb: &mut FrameBuffer,
) {
    let cursor = session
        .startup()
        .cursor()
        .filter(|c| !c.is_exited())
        .map(|c| (40u8, c.sprite_y()));
    let ppu = build_main_menu_ppu(session, retail, cursor);
    ppu.render(fb, &session.league().chr_banks);
}

/// Renders the retail Preseason Mode overlapping sub-menu through `Ppu2C02`.
/// Exposes only the 3 supported control modes so presentation never diverges
/// from `GameSession::step_preseason_mode`.
pub fn render_retail_preseason_mode(
    session: &GameSession,
    retail: &RetailPresentation,
    cursor_idx: u8,
    fb: &mut FrameBuffer,
) {
    let row_y = 96u8.saturating_add((cursor_idx % 3).saturating_mul(16));
    let mut ppu = build_main_menu_ppu(session, retail, Some((48, row_y)));
    draw_retail_box(&mut ppu, 1, 5, 10, 15, 8);
    if let Some(hdr) = retail.main_menu_rows.first() {
        put_menu_text(&mut ppu, 1, 6, 10, hdr);
    }
    let away_label = retail
        .preseason_modes
        .first()
        .map_or("MAN VS COM", String::as_str);
    let cpu_label = retail
        .preseason_modes
        .last()
        .map_or("COM VS COM", String::as_str);
    for (i, label) in [away_label, "COM VS MAN", cpu_label].iter().enumerate() {
        put_menu_text(&mut ppu, 1, 7, 12 + i * 2, label);
    }
    ppu.render(fb, &session.league().chr_banks);
}

/// Renders the retail 28-Team Select grid through `Ppu2C02` with all 28
/// extracted helmets, BG palettes, and OAM stripe/logo overlays.
pub fn render_retail_team_select(
    session: &GameSession,
    retail: &RetailPresentation,
    away_idx: usize,
    home_idx: usize,
    picking_home: bool,
    fb: &mut FrameBuffer,
) {
    let mut ppu = Ppu2C02::new();
    ppu.ppu_ctrl = 0x88;
    ppu.chr_slots = [24, 25, 122, 123, 15, 29, 122, 123];
    ppu.palette_ram[..16].copy_from_slice(&retail.palettes.team_select_bg);
    ppu.palette_ram[16..32].copy_from_slice(&retail.palettes.team_select_sp);
    ppu.clear_nametable(0, 0x00);

    // Top row: `PRESEASON` (col 2) + `SELECT TEAM` (col 18, gold pal 2)
    put_menu_text(&mut ppu, 0, 2, 2, &retail.team_select_left);
    put_menu_text(&mut ppu, 0, 18, 2, &retail.team_select_right);
    ppu.fill_attr_rect(0, 16, 2, 14, 2, 2);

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
                    p1_pos = Some((((col_x + 2) * 8) as u8, (row * 8) as u8));
                }
                if picking_home && idx == home_idx {
                    p2_pos = Some((((col_x + 2) * 8) as u8, (row * 8) as u8));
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

    ppu.render(fb, &session.league().chr_banks);
}
