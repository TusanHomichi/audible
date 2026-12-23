//! 1:1 retail 2C02 PPU match screen compositors: Stadium Coin Toss, 2×4
//! Playbook, and On-Field Football with MMC3 scanline HUD split and 8×16 OAM.

use super::put_menu_text;
use crate::field::{MatchPhase, MatchState, TeamSide};
use crate::ppu::FrameBuffer;
use crate::ppu2c02::{Ppu2C02, ScanlineBand};
use crate::retail::RetailPresentation;

/// Composes the active match screen's [`Ppu2C02`] hardware state (Coin Toss,
/// 2×4 Playbook, or On-Field Football), or `None` for non-2C02 fallback screens.
#[must_use]
pub fn compose_retail_match(state: &MatchState, retail: &RetailPresentation) -> Option<Ppu2C02> {
    match &state.phase {
        MatchPhase::CoinToss { .. } => Some(compose_retail_coin_toss(state, retail)),
        MatchPhase::PlayCall {
            offense,
            cursor,
            defense_call,
            ..
        } => Some(compose_retail_playbook(
            state,
            retail,
            *offense,
            *cursor,
            *defense_call,
        )),
        MatchPhase::FinalScore => None,
        _ => Some(compose_retail_on_field(state, retail)),
    }
}

/// Renders an active match screen through `Ppu2C02` using retail CHR banks,
/// palettes, stadium/field metatiles, 8×16 player sprites, and 2×4 playbook tiles.
pub fn render_retail_match(
    state: &MatchState,
    retail: &RetailPresentation,
    chr_banks: &[u8],
    fb: &mut FrameBuffer,
) {
    let Some(ppu) = compose_retail_match(state, retail) else {
        state.render(fb, chr_banks);
        return;
    };
    ppu.render(fb, chr_banks);
    match &state.phase {
        MatchPhase::CoinToss { .. } | MatchPhase::FinalScore => {}
        MatchPhase::PlayCall { .. } => {
            if state.paused {
                state.render_overlays(fb);
            }
        }
        _ => state.render_overlays(fb),
    }
}

/// Centers a 1..=5 char HUD label between bracket tiles at cols 12 and 18.
fn put_bracketed_hud_text(ppu: &mut Ppu2C02, row: usize, text: &str) {
    let trimmed: String = text.chars().take(5).collect();
    let col = 13 + (5usize.saturating_sub(trimmed.len())) / 2;
    put_menu_text(ppu, 0, col, row, &trimmed);
}

fn blit_block_4x4(
    ppu: &mut Ppu2C02,
    nt: usize,
    cb: usize,
    rb: usize,
    blk: &crate::retail::RetailBlock4x4,
    attr_override: Option<u8>,
) {
    for dr in 0..4 {
        for dc in 0..4 {
            ppu.set_tile(nt, cb * 4 + dc, rb * 4 + dr, blk.tiles[dr * 4 + dc]);
        }
    }
    ppu.nametables[nt][960 + rb * 8 + cb] = attr_override.unwrap_or(blk.attr);
}

fn compose_retail_coin_toss(state: &MatchState, retail: &RetailPresentation) -> Ppu2C02 {
    let mut ppu = Ppu2C02::new();
    ppu.ppu_ctrl = 0x88;
    ppu.scroll_y = 0xFF;
    ppu.chr_slots = [24, 25, 38, 39, 2, 85, 0, 51];
    ppu.palette_ram[..16].copy_from_slice(&retail.palettes.coin_toss_bg);
    // Stadium bleacher accent color ($18 tan/brown, matching retail Coin Toss stadium palette)
    ppu.palette_ram[9] = 0x18;
    // 1P (left) uses primary/home uniform, 2P (right) uses contrast/away uniform;
    // pal 0 = 1P light skin, pal 1 = 1P dark skin, pal 2 = 2P light skin, pal 3 = referee.
    let ak = state.away.uniform.home;
    let hk = state.home.uniform.away;
    ppu.palette_ram[16..32].copy_from_slice(&[
        0x0F, ak.pants, 0x36, ak.jersey, 0x0F, ak.pants, ak.skin, ak.jersey, 0x0F, hk.pants, 0x36,
        hk.jersey, 0x0F, 0x0F, 0x36, 0x30,
    ]);
    ppu.clear_nametable(0, 0x00);

    // Compose Stadium sky, clouds, scoreboard, roof, bleachers, and turf directly from
    // the 10 extracted Bank 10 4x4 metatile blocks in `retail.stadium_blocks`.
    if retail.stadium_blocks.len() >= 10 {
        const ROW0: [usize; 8] = [0, 8, 9, 0, 7, 0, 8, 9];
        const ROW1: [usize; 8] = [1, 2, 2, 3, 4, 1, 2, 2];
        const ROW2: [usize; 8] = [5, 6, 5, 6, 5, 6, 5, 6];
        for (cb, &bi) in ROW0.iter().enumerate() {
            blit_block_4x4(&mut ppu, 0, cb, 0, &retail.stadium_blocks[bi], Some(0x00));
        }
        for (cb, &bi) in ROW1.iter().enumerate() {
            blit_block_4x4(&mut ppu, 0, cb, 1, &retail.stadium_blocks[bi], None);
        }
        for (cb, &bi) in ROW2.iter().enumerate() {
            blit_block_4x4(&mut ppu, 0, cb, 2, &retail.stadium_blocks[bi], None);
        }
    }

    // Green turf strip (rows 12..13, pal 1)
    for r in 12..14 {
        for c in 0..32 {
            ppu.set_tile(0, c, r, 0x01);
        }
    }
    ppu.fill_attr_rect(0, 0, 12, 32, 2, 1);

    // Matchup text on black lower half (rows 17..22)
    put_menu_text(&mut ppu, 0, 7, 17, "1P");
    put_menu_text(&mut ppu, 0, 23, 17, "2P");
    let a_id = usize::from(state.away.id);
    let h_id = usize::from(state.home.id);
    let a_city = retail
        .team_cities
        .get(a_id)
        .map_or(state.away.code.as_str(), String::as_str);
    let a_masc = retail.team_mascots.get(a_id).map_or("", String::as_str);
    let h_city = retail
        .team_cities
        .get(h_id)
        .map_or(state.home.code.as_str(), String::as_str);
    let h_masc = retail.team_mascots.get(h_id).map_or("", String::as_str);
    put_menu_text(
        &mut ppu,
        0,
        (17usize.saturating_sub(a_city.len()) / 2).max(1),
        19,
        a_city,
    );
    put_menu_text(
        &mut ppu,
        0,
        (17usize.saturating_sub(a_masc.len()) / 2).max(1),
        20,
        a_masc,
    );
    put_menu_text(&mut ppu, 0, 15, 20, "VS");
    put_menu_text(
        &mut ppu,
        0,
        25usize.saturating_sub(h_city.len().div_ceil(2)).max(17),
        19,
        h_city,
    );
    put_menu_text(
        &mut ppu,
        0,
        25usize.saturating_sub(h_masc.len().div_ceil(2)).max(17),
        20,
        h_masc,
    );
    put_menu_text(&mut ppu, 0, 6, 22, state.control.side_tag(TeamSide::Away));
    put_menu_text(&mut ppu, 0, 22, 22, state.control.side_tag(TeamSide::Home));

    // Authentic 2x2 captains & referee OAM sprites
    ppu.put_sprite(1, 60, 86, 0x02, 0x40);
    ppu.put_sprite(2, 60, 94, 0x03, 0x40);
    ppu.put_sprite(3, 68, 86, 0x00, 0x40);
    ppu.put_sprite(4, 68, 94, 0x01, 0x40);
    ppu.put_sprite(5, 122, 82, 0xD0, 0x03);
    ppu.put_sprite(6, 122, 90, 0xD2, 0x03);
    ppu.put_sprite(7, 130, 82, 0xD1, 0x03);
    ppu.put_sprite(8, 130, 90, 0xD3, 0x03);
    ppu.put_sprite(9, 180, 86, 0x00, 0x02);
    ppu.put_sprite(10, 180, 94, 0x01, 0x02);
    ppu.put_sprite(11, 188, 86, 0x02, 0x02);
    ppu.put_sprite(12, 188, 94, 0x03, 0x02);

    ppu
}

fn compose_retail_playbook(
    state: &MatchState,
    retail: &RetailPresentation,
    offense: TeamSide,
    cursor: u8,
    defense_call: u8,
) -> Ppu2C02 {
    let mut ppu = Ppu2C02::new();
    ppu.ppu_ctrl = 0x88;
    ppu.scroll_y = 0xFF;
    ppu.chr_slots = [32, 33, 30, 31, 15, 9, 7, 8];
    ppu.palette_ram[..16].copy_from_slice(&retail.palettes.playbook_bg);
    ppu.palette_ram[16..32].copy_from_slice(&retail.palettes.playbook_sp);
    ppu.clear_nametable(0, 0x00);
    ppu.fill_attr(0, 1);
    ppu.fill_attr_rect(0, 0, 0, 32, 4, 0);
    ppu.fill_attr_rect(0, 0, 28, 32, 2, 0);
    // Retail Playbook attribute bytes for controller pad button rows (rows 14..15 and 24..27)
    ppu.nametables[0][960 + 24..960 + 32]
        .copy_from_slice(&[0x55, 0xA5, 0xD5, 0xE5, 0x95, 0x65, 0xB5, 0x75]);
    ppu.nametables[0][960 + 48..960 + 56]
        .copy_from_slice(&[0x55, 0x5A, 0x5D, 0x56, 0x59, 0x56, 0x5B, 0x55]);

    // Top HUD: team mascots + bracketed clock/score + READY
    let a_name = retail
        .team_mascots
        .get(usize::from(state.away.id))
        .map_or(state.away.code.as_str(), String::as_str);
    let h_name = retail
        .team_mascots
        .get(usize::from(state.home.id))
        .map_or(state.home.code.as_str(), String::as_str);
    put_menu_text(&mut ppu, 0, 1, 2, a_name);
    put_menu_text(&mut ppu, 0, 21, 2, h_name);
    // Bracketed clock & score inside cols 13..=17
    let mins = state.clock_seconds / 60;
    let secs = state.clock_seconds % 60;
    let clock_s = format!("{mins:>2}:{secs:02}");
    let score_s = format!("{}-{}", state.away_stats.score, state.home_stats.score);
    ppu.set_tile(0, 12, 2, 0x3C);
    put_menu_text(&mut ppu, 0, 13, 2, &clock_s);
    ppu.set_tile(0, 18, 2, 0x3D);
    ppu.set_tile(0, 12, 3, 0x3E);
    put_bracketed_hud_text(&mut ppu, 3, &score_s);
    ppu.set_tile(0, 18, 3, 0x3F);
    // READY indicator
    for (i, &t) in [0x65, 0x66, 0x67, 0x68, 0x69, 0x00, 0x6A]
        .iter()
        .enumerate()
    {
        ppu.set_tile(0, 22 + i, 3, t);
    }

    // Authentic 2x4 Playbook grid borders (rows 4..25)
    // Row 4 top border
    ppu.set_tile(0, 1, 4, 0x28);
    ppu.set_tile(0, 2, 4, 0x29);
    for box_i in 0..4usize {
        let c0 = 3 + box_i * 7;
        for c in c0..c0 + 6 {
            ppu.set_tile(0, c, 4, 0x5E);
        }
        ppu.set_tile(0, c0 + 6, 4, if box_i < 3 { 0x85 } else { 0x88 });
    }
    // Row 5 ball-carrier last name headers derived from the exact `PlayMenuEntry` used by `snap_ball`
    ppu.set_tile(0, 1, 5, 0x2A);
    ppu.set_tile(0, 2, 5, 0x84);
    let off_team = state.team(offense);
    for box_i in 0..4usize {
        let c0 = 3 + box_i * 7;
        let play = state.play_for(offense, box_i as u8);
        let carrier_slot = play.run_carrier_roster_slot();
        let short: String = off_team
            .player(carrier_slot)
            .last_name
            .chars()
            .take(6)
            .collect();
        put_menu_text(&mut ppu, 0, c0, 5, &short);
        ppu.set_tile(0, c0 + 6, 5, if box_i < 3 { 0x2B } else { 0x5F });
    }

    // Row 6 separator under names
    ppu.set_tile(0, 1, 6, 0x2A);
    ppu.set_tile(0, 2, 6, 0x80);
    for box_i in 0..4usize {
        let c0 = 3 + box_i * 7;
        for c in c0..c0 + 6 {
            ppu.set_tile(0, c, 6, 0x81);
        }
        ppu.set_tile(0, c0 + 6, 6, if box_i < 3 { 0x24 } else { 0x25 });
    }

    // Left RUN / PASS vertical brackets
    for &(r, ch) in &[
        (8usize, b'R'),
        (9, b'U'),
        (10, b'N'),
        (19, b'P'),
        (20, b'A'),
        (21, b'S'),
        (22, b'S'),
    ] {
        ppu.set_tile(0, 1, r, ch);
    }
    for r in [12, 13, 14, 17, 24] {
        ppu.set_tile(0, 1, r, 0x2A);
    }
    ppu.set_tile(0, 1, 15, 0x5B);
    ppu.set_tile(0, 2, 15, 0x2F);
    ppu.set_tile(0, 1, 16, 0x5C);
    ppu.set_tile(0, 2, 16, 0x5D);
    ppu.set_tile(0, 1, 25, 0x5B);
    ppu.set_tile(0, 2, 25, 0x2F);

    // Middle divider row 16
    for box_i in 0..4usize {
        let c0 = 3 + box_i * 7;
        for c in c0..c0 + 6 {
            ppu.set_tile(0, c, 16, 0x86);
        }
        ppu.set_tile(0, c0 + 6, 16, if box_i < 3 { 0x6B } else { 0x87 });
    }

    // Green interior rows (7..14 = Run, 17..24 = Pass) + authentic retail route tiles & mini controller badges
    let pad_top: [[u8; 4]; 4] = [
        [0x1C, 0x1D, 0x14, 0x15],
        [0x18, 0x11, 0x14, 0x15],
        [0x10, 0x19, 0x14, 0x15],
        [0x10, 0x11, 0x14, 0x15],
    ];
    let pad_bot_run: [[u8; 4]; 4] = [
        [0x12, 0x13, 0x16, 0x17],
        [0x1A, 0x13, 0x16, 0x17],
        [0x12, 0x1B, 0x16, 0x17],
        [0x1E, 0x1F, 0x16, 0x17],
    ];
    let pad_bot_pass: [[u8; 4]; 4] = [
        [0x12, 0x13, 0x22, 0x23],
        [0x1A, 0x13, 0x22, 0x23],
        [0x12, 0x1B, 0x22, 0x23],
        [0x1E, 0x1F, 0x22, 0x23],
    ];

    let human_off = state.control.calls_plays(offense);
    let active_slot = if human_off { cursor } else { defense_call };
    for (row_group, r_start) in [(0usize, 7usize), (1usize, 17usize)] {
        for r in r_start..(r_start + 8) {
            ppu.set_tile(0, 2, r, 0x82);
            for box_i in 0..4usize {
                let c0 = 3 + box_i * 7;
                for c in c0..c0 + 6 {
                    ppu.set_tile(0, c, r, 0x01);
                }
                ppu.set_tile(0, c0 + 6, r, if box_i < 3 { 0x26 } else { 0x27 });
            }
        }
        // Bottom row of each box (rows 15 and 25) with controller badge bottom
        let r_bot = r_start + 8;
        for box_i in 0..4usize {
            let c0 = 3 + box_i * 7;
            ppu.set_tile(0, c0, r_bot, 0x83);
            ppu.set_tile(0, c0 + 5, r_bot, 0x83);
            ppu.set_tile(0, c0 + 6, r_bot, if box_i < 3 { 0x2C } else { 0x2D });
            for k in 0..4 {
                ppu.set_tile(0, c0 + 1 + k, r_bot - 1, pad_top[box_i][k]);
                let bot = if row_group == 0 {
                    pad_bot_run[box_i][k]
                } else {
                    pad_bot_pass[box_i][k]
                };
                ppu.set_tile(0, c0 + 1 + k, r_bot, bot);
            }
            // Clean schematic play diagram derived directly from the active play's
            // slot (`box_i == play_slot % 4`, matching `spawn_scrimmage_formation`
            // `route_kind`) and ball carrier (`PlayMenuEntry::run_carrier_actor`).
            let slot_idx = row_group * 4 + box_i;
            let play = state.play_for(offense, slot_idx as u8);
            draw_play_schematic(&mut ppu, c0, r_start, play, box_i);
            if usize::from(active_slot) == slot_idx {
                // OAM selection arrow in top-left of highlighted play card
                ppu.put_sprite(0, (c0 * 8) as u8, (r_start * 8) as u8, 0x00, 0x00);
            }
        }
    }

    // Bottom strip (rows 26..27): special-teams selector when Punt/FG highlighted, else down/mini-field/qtr
    if human_off && cursor >= 8 {
        let label = if cursor == 8 {
            "SPECIAL: >PUNT<   FIELD GOAL"
        } else {
            "SPECIAL:  PUNT   >FIELD GOAL<"
        };
        put_menu_text(&mut ppu, 0, 2, 26, label);
    } else {
        let down_ch = b'0' + state.down.clamp(1, 4);
        let to_go = ((state.first_down_x - state.los_x) * offense.dir())
            .round()
            .clamp(1.0, 99.0) as u8;
        ppu.set_tile(0, 2, 26, down_ch);
        for (i, &t) in [0x02, 0x03, 0x06, 0x07].iter().enumerate() {
            ppu.set_tile(0, 3 + i, 26, t);
        }
        put_menu_text(&mut ppu, 0, 7, 26, &format!("{to_go:<2}"));
        for (i, &t) in [
            0x70, 0x71, 0x74, 0x75, 0x6C, 0x6D, 0x71, 0x74, 0x75, 0x6C, 0x6D, 0x71, 0x74, 0x7E,
        ]
        .iter()
        .enumerate()
        {
            ppu.set_tile(0, 10 + i, 26, t);
        }
        for (i, &t) in [
            0x72, 0x73, 0x76, 0x77, 0x6E, 0x6F, 0x7A, 0x7B, 0x78, 0x6E, 0x79, 0x7C, 0x7D, 0x7F,
        ]
        .iter()
        .enumerate()
        {
            ppu.set_tile(0, 10 + i, 27, t);
        }
        ppu.fill_attr_rect(0, 10, 26, 14, 2, 1);
        ppu.set_tile(0, 26, 26, b'0' + state.quarter.clamp(1, 4));
        for (i, &t) in [0x04, 0x05, 0x40].iter().enumerate() {
            ppu.set_tile(0, 27 + i, 26, t);
        }
    }

    ppu
}

/// Renders a clean schematic formation and route diagram inside a 6×7 Playbook card
/// using Bank 30/31 dot and arrow tiles, driven by the play's actual `PlayMenuEntry`.
fn draw_play_schematic(
    ppu: &mut Ppu2C02,
    c0: usize,
    r0: usize,
    play: &crate::league::PlayMenuEntry,
    variant: usize,
) {
    // Offensive line column + split receivers
    let ol_c = if play.is_pass { c0 + 3 } else { c0 + 2 };
    ppu.set_tile(0, ol_c, r0, 0x91);
    ppu.set_tile(0, ol_c, r0 + 2, 0x96);
    ppu.set_tile(0, ol_c, r0 + 3, 0x9C);
    ppu.set_tile(0, ol_c, r0 + 4, 0x96);
    ppu.set_tile(0, ol_c, r0 + 6, 0x94);

    if !play.is_pass {
        // Backfield dots & carrier route lane keyed on `run_carrier_actor` and `variant`
        ppu.set_tile(0, ol_c + 1, r0 + 3, 0x99);
        let lane_r = match (play.run_carrier_actor, variant) {
            (0, _) => r0 + 3, // QB keeper straight ahead
            (3, _) => r0 + 1, // WR1 reverse top lane
            (4, _) => r0 + 5, // WR2 reverse bottom lane
            (_, 0) => r0 + 2, // off-tackle upper
            (_, 1) => r0 + 3, // dive middle
            (_, 2) => r0 + 4, // off-tackle lower
            _ => r0 + 5,      // sweep wide
        };
        ppu.set_tile(0, ol_c + 2, r0 + 3, 0x98);
        ppu.set_tile(0, ol_c + 3, r0 + 3, 0x91);
        ppu.set_tile(0, ol_c - 1, lane_r, 0xB4);
        ppu.set_tile(0, ol_c, lane_r, 0xB1);
        ppu.set_tile(0, ol_c + 1, lane_r, 0xB1);
        ppu.set_tile(0, ol_c + 2, lane_r, 0xD8);
    } else {
        // Top & bottom receiver routes + interior route variation keyed on `variant`
        for c in c0 + 1..ol_c {
            ppu.set_tile(0, c, r0, 0xB1);
            ppu.set_tile(0, c, r0 + 6, 0xAB);
        }
        ppu.set_tile(0, c0, r0, 0xB4);
        ppu.set_tile(0, c0, r0 + 6, 0xA1);
        let mid_r = match variant {
            0 => r0 + 1,
            1 => r0 + 2,
            2 => r0 + 4,
            _ => r0 + 5,
        };
        ppu.set_tile(0, c0 + 1, mid_r, 0xB4);
        ppu.set_tile(0, c0 + 2, mid_r, 0xB1);
        ppu.set_tile(0, ol_c + 1, r0 + 3, 0xC9);
    }
}

fn compose_retail_on_field(state: &MatchState, retail: &RetailPresentation) -> Ppu2C02 {
    let mut ppu = Ppu2C02::new();
    ppu.ppu_ctrl = 0xA8; // 8x16 sprites!
    // Band 0 (y = 0..32): fixed HUD — Bank 24/25 for Kickoff/Kick power gauge, Bank 32/33 for clock/score brackets
    let is_kick_meter = matches!(
        state.phase,
        MatchPhase::KickoffMeter { .. } | MatchPhase::KickMeter { .. }
    );
    ppu.chr_slots = if is_kick_meter {
        [24, 25, 28, 29, 2, 9, 10, 8]
    } else {
        [32, 33, 28, 29, 2, 9, 10, 8]
    };
    ppu.palette_ram[..16].copy_from_slice(&retail.palettes.field_bg);
    // 1P (left) uses primary/home uniform, 2P (right) uses contrast/away uniform;
    // pal 0/1 = 1P light/dark skin, pal 2/3 = 2P light/dark skin (`[0x0F, pants, skin, jersey]`).
    let ak = state.away.uniform.home;
    let hk = state.home.uniform.away;
    ppu.palette_ram[16..32].copy_from_slice(&[
        0x0F, ak.pants, 0x36, ak.jersey, 0x0F, ak.pants, ak.skin, ak.jersey, 0x0F, hk.pants, 0x36,
        hk.jersey, 0x0F, hk.pants, hk.skin, hk.jersey,
    ]);
    ppu.clear_nametable(0, 0x00);
    ppu.clear_nametable(1, 0x01);

    // Top HUD on NT0 (rows 0..3, fixed scroll_x = 0)
    let left_lbl = state.active_side_player_label(TeamSide::Away);
    let right_lbl = state.active_side_player_label(TeamSide::Home);
    put_menu_text(&mut ppu, 0, 1, 2, &left_lbl);
    match state.phase {
        MatchPhase::KickoffMeter { meter, .. } | MatchPhase::KickMeter { meter, .. } => {
            // Retail bordered blue+pink power meter in top right HUD (`cols 16..=29`)
            ppu.set_tile(0, 16, 2, 0x04);
            let filled = (usize::from(meter) * 12) / 100;
            for c in 0..12 {
                let tile = if c < filled {
                    0x12
                } else if c == filled && filled > 0 {
                    0x07
                } else {
                    0x06
                };
                ppu.set_tile(0, 17 + c, 2, tile);
            }
            ppu.set_tile(0, 29, 2, 0x05);
        }
        _ => {
            let mins = state.clock_seconds / 60;
            let secs = state.clock_seconds % 60;
            let clock_s = format!("{mins:>2}:{secs:02}");
            let score_s = format!("{}-{}", state.away_stats.score, state.home_stats.score);
            ppu.set_tile(0, 12, 2, 0x3C);
            put_menu_text(&mut ppu, 0, 13, 2, &clock_s);
            ppu.set_tile(0, 18, 2, 0x3D);
            ppu.set_tile(0, 12, 3, 0x3E);
            put_bracketed_hud_text(&mut ppu, 3, &score_s);
            ppu.set_tile(0, 18, 3, 0x3F);
            put_menu_text(&mut ppu, 0, 20, 2, &right_lbl);
        }
    }

    // Band 1 (y = 32..224): MMC3 scanline split -> 4-tile-aligned horizontal scrolling across NT1 -> NT0
    // Aligning `base_tile_x` to a 4-tile (32 px) attribute boundary guarantees zero palette bleed on the 50-yd shield!
    let cam_px = (state.camera_x_yards() * 8.0).round() as i32;
    let fine_x = cam_px.rem_euclid(32) as u16;
    let base_tile_x = cam_px.div_euclid(32) * 4;
    ppu.bands.push(ScanlineBand {
        start_y: 32,
        chr_slots: [20, 21, 28, 29, 2, 9, 10, 8],
        scroll_x: fine_x,
        scroll_y: 0,
        ppu_ctrl: 0xA9, // NT1 + 8x16 sprites (wraps seamlessly into NT0 cols 0..4)
    });
    ppu.fill_attr(1, 2);
    ppu.fill_attr_rect(1, 0, 4, 32, 2, 3);
    ppu.fill_attr_rect(0, 0, 4, 8, 26, 2);
    ppu.fill_attr_rect(0, 0, 4, 8, 2, 3);

    // Populate 36 columns (`NT1 cols 0..32` + `NT0 cols 0..4`) from 4-tile-aligned world coords
    // Field scale: 1 yard = 1 tile (8 px). Left goal = 10, 50-yd line = 62 (shield = 60..=63), Right goal = 110.
    let crowd_top: [u8; 8] = [0x04, 0x05, 0x08, 0x09, 0x0C, 0x0D, 0x10, 0x11];
    let crowd_bot: [u8; 8] = [0x06, 0x07, 0x0A, 0x0B, 0x0E, 0x0F, 0x12, 0x13];
    for step in 0..36usize {
        let (nt, col) = if step < 32 {
            (1usize, step)
        } else {
            (0usize, step - 32)
        };
        let wx = base_tile_x + step as i32;
        // Crowd strip rows 4..5
        let ci = wx.rem_euclid(8) as usize;
        ppu.set_tile(nt, col, 4, crowd_top[ci]);
        ppu.set_tile(nt, col, 5, crowd_bot[ci]);
        ppu.set_tile(nt, col, 6, 0x01);
        // Top & bottom sidelines (rows 7 & 26)
        let is_50 = wx == 61;
        let is_5yd = (11..=111).contains(&wx) && ((wx - 1) % 5 == 0);
        ppu.set_tile(
            nt,
            col,
            7,
            if is_50 {
                0x90
            } else if is_5yd {
                0x84
            } else {
                0x85
            },
        );
        ppu.set_tile(
            nt,
            col,
            26,
            if is_50 {
                0x92
            } else if is_5yd {
                0x86
            } else {
                0x87
            },
        );
        ppu.set_tile(nt, col, 27, 0x01);
        ppu.set_tile(nt, col, 28, 0x01);
        ppu.set_tile(nt, col, 29, 0x01);

        // Yard lines & 4-row hash marks (rows 8..25)
        for r in 8..26 {
            let t = if r == 15 {
                if is_5yd { 0x8C } else { 0x95 }
            } else if r == 18 {
                if is_5yd { 0x8E } else { 0x94 }
            } else if is_50 {
                0x9A
            } else if is_5yd {
                0x98
            } else {
                0x01
            };
            ppu.set_tile(nt, col, r, t);
        }

        // Midfield 50-yard Shield from extracted Bank 22 `midfield_50_blocks` (wx = 60..=63, 4-tile aligned!)
        if (60..=63).contains(&wx) && retail.midfield_50_blocks.len() >= 6 {
            let dx = (wx - 60) as usize;
            for (bi, blk) in retail.midfield_50_blocks.iter().take(6).enumerate() {
                let r_base = 4 + bi * 4;
                for dr in 0..4 {
                    if r_base + dr < 28 {
                        ppu.set_tile(nt, col, r_base + dr, blk.tiles[dr * 4 + dx]);
                    }
                }
                if dx == 0 {
                    ppu.nametables[nt][960 + (r_base / 4) * 8 + (col / 4)] = blk.attr;
                }
            }
        }

        // Authentic yard numbers (`<10..40`, `40..10>`)
        for &(yard_wx, top_tiles, bot_tiles) in &[
            (
                21i32,
                [0x9D, 0xB0, 0xB1, 0xA0, 0xA1],
                [0x9D, 0xA0, 0xA1, 0xB4, 0xB5],
            ),
            (
                31,
                [0x9D, 0xB0, 0xB1, 0xA4, 0xA5],
                [0x9D, 0xA4, 0xA5, 0xB4, 0xB5],
            ),
            (
                41,
                [0x9D, 0xB0, 0xB1, 0xAC, 0xAD],
                [0x9D, 0xA8, 0xA9, 0xB4, 0xB5],
            ),
            (
                51,
                [0x9D, 0xB0, 0xB1, 0xA6, 0xA7],
                [0x9D, 0xA2, 0xA3, 0xB4, 0xB5],
            ),
            (
                71,
                [0xB0, 0xB1, 0xA6, 0xA7, 0x9C],
                [0xA2, 0xA3, 0xB4, 0xB5, 0x9C],
            ),
            (
                81,
                [0xB0, 0xB1, 0xAC, 0xAD, 0x9C],
                [0xA8, 0xA9, 0xB4, 0xB5, 0x9C],
            ),
            (
                91,
                [0xB0, 0xB1, 0xA4, 0xA5, 0x9C],
                [0xA4, 0xA5, 0xB4, 0xB5, 0x9C],
            ),
            (
                101,
                [0xB0, 0xB1, 0xA0, 0xA1, 0x9C],
                [0xA0, 0xA1, 0xB4, 0xB5, 0x9C],
            ),
        ] {
            let rel = wx - (yard_wx - 2);
            if (0..5).contains(&rel) {
                let u = rel as usize;
                ppu.set_tile(nt, col, 9, top_tiles[u]);
                ppu.set_tile(nt, col, 24, bot_tiles[u]);
            }
        }
        // Field oval emblem at 35-yard lines (`wx = 44..=47` and `wx = 75..=78`)
        for oval_start in [44i32, 75] {
            let rel = wx - oval_start;
            if (0..4).contains(&rel) {
                const TOP: [u8; 4] = [0xE8, 0xE9, 0xEC, 0xED];
                const BOT: [u8; 4] = [0xEA, 0xEB, 0xEE, 0xEF];
                ppu.set_tile(nt, col, 16, TOP[rel as usize]);
                ppu.set_tile(nt, col, 17, BOT[rel as usize]);
            }
        }
    }

    // Authentic 8x16 hardware OAM sprites:
    // Reserve highest-priority OAM slots for gameplay-critical markers (ball,
    // controlled-player `1`/`2` indicator, pass-target indicator, and controlled
    // player) so the hardware 8-sprites-per-scanline limit never suppresses them
    // behind clustered linemen.
    let mut sp_slot = 0usize;
    let ball = state.ball_screen_pos();
    if let Some((bx, by)) = ball
        && (0..248).contains(&bx)
        && (32..224).contains(&by)
    {
        ppu.put_sprite(sp_slot, bx as u8, by as u8, 0xA1, 0x00);
        sp_slot += 1;
    }

    let actors = state.actor_render_list();
    for actor in &actors {
        if actor.px < -8 || actor.px > 248 || actor.py < 36 || actor.py > 224 {
            continue;
        }
        let x0 = actor.px.clamp(0, 240) as u8;
        let y0 = (actor.py - 8).clamp(32, 214) as u8;
        let pal = if actor.side == TeamSide::Away {
            0u8
        } else {
            2u8
        };
        if actor.is_controlled && sp_slot < 64 {
            let marker_tile = if actor.side == TeamSide::Away {
                0x2D
            } else {
                0x2F
            };
            ppu.put_sprite(
                sp_slot,
                x0.saturating_add(4),
                y0.saturating_sub(14),
                marker_tile,
                pal,
            );
            sp_slot += 1;
        } else if actor.is_target && sp_slot < 64 {
            ppu.put_sprite(
                sp_slot,
                x0.saturating_add(4),
                y0.saturating_sub(14),
                0x33,
                0x02,
            );
            sp_slot += 1;
        }
    }

    let emit_actor =
        |ppu: &mut Ppu2C02, sp_slot: &mut usize, actor: &crate::field::ActorRenderInfo| {
            if *sp_slot + 2 > 64 {
                return;
            }
            if actor.px < -8 || actor.px > 248 || actor.py < 36 || actor.py > 224 {
                return;
            }
            let pal = if actor.side == TeamSide::Away {
                0u8
            } else {
                2u8
            };
            // Upright 8x16 player sprites from `kb 2` (`0x03/0x01`, `0x0F/0x0D`), diving (`0x87/0x85`)
            let (t_l, t_r) = if actor.diving {
                (0x87, 0x85)
            } else if (actor.anim_tick / 5).is_multiple_of(2) {
                (0x03, 0x01)
            } else {
                (0x0F, 0x0D)
            };
            let (left_t, right_t, flip) = if actor.facing_right {
                (t_l, t_r, 0x40u8)
            } else {
                (t_r, t_l, 0x00u8)
            };
            let x0 = actor.px.clamp(0, 240) as u8;
            let y0 = (actor.py - 8).clamp(32, 214) as u8;
            ppu.put_sprite(*sp_slot, x0, y0, left_t, flip | pal);
            ppu.put_sprite(*sp_slot + 1, x0.saturating_add(8), y0, right_t, flip | pal);
            *sp_slot += 2;
        };

    for actor in actors.iter().filter(|a| a.is_controlled) {
        emit_actor(&mut ppu, &mut sp_slot, actor);
    }
    for actor in actors.iter().filter(|a| !a.is_controlled) {
        emit_actor(&mut ppu, &mut sp_slot, actor);
    }

    ppu
}
