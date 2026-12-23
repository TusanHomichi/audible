//! `256 x 240` NES PPU rendering for Audible's startup, title, main menu,
//! preseason mode/team grid, season hub, and team data screens — aligned with
//! the `jgenesis` NES oracle's exact palettes and layout proportions.

use super::{GameScreen, GameSession, MAIN_MENU_LABELS, Standing};
use crate::field::ControlMode;
use crate::league::{LEAGUE_TEAMS, POSITION_LABELS, ROSTER_SLOTS};
use crate::ppu::{FrameBuffer, NES_HEIGHT, NES_PIXEL_COUNT, NES_WIDTH, nes_color};
use crate::ppu2c02::Ppu2C02;
use crate::start::StartStage;

/// Classic starry sky positions on the black title screen (`02_title` oracle layout).
const TITLE_STARS: [(i32, i32, u8); 14] = [
    (12, 48, 0x21),
    (90, 112, 0x26),
    (130, 152, 0x21),
    (170, 80, 0x21),
    (218, 160, 0x21),
    (246, 128, 0x11),
    (30, 116, 0x27),
    (64, 34, 0x30),
    (196, 36, 0x25),
    (234, 62, 0x28),
    (44, 178, 0x26),
    (148, 198, 0x21),
    (204, 194, 0x30),
    (16, 146, 0x25),
];

impl GameSession {
    fn retail_2c02(&self) -> Option<&crate::retail::RetailPresentation> {
        self.league
            .retail
            .as_ref()
            .filter(|_| self.league.chr_banks.len() >= 128 * 1024)
    }

    /// Composes the current screen's [`Ppu2C02`] hardware state when retail
    /// presentation assets and 128 KiB CHR banks are mounted and the active
    /// screen renders through `Ppu2C02`.
    #[must_use]
    pub fn compose_ppu(&self) -> Option<Ppu2C02> {
        let retail = self.retail_2c02()?;
        match &self.screen {
            GameScreen::Startup => match self.startup.stage() {
                StartStage::Title | StartStage::TitleToMenu => {
                    Some(crate::retail_render::compose_retail_title(self, retail))
                }
                StartStage::Menu | StartStage::Selected { .. } => {
                    Some(crate::retail_render::compose_retail_main_menu(self, retail))
                }
                _ => None,
            },
            GameScreen::PreseasonMode { cursor } => Some(
                crate::retail_render::compose_retail_preseason_mode(self, retail, *cursor),
            ),
            GameScreen::PreseasonSelect {
                away_idx,
                home_idx,
                picking_home,
                ..
            } => Some(crate::retail_render::compose_retail_team_select(
                retail,
                *away_idx,
                *home_idx,
                *picking_home,
            )),
            GameScreen::Match { state, .. } => {
                crate::retail_render::compose_retail_match(state, retail)
            }
            GameScreen::SeasonHub { .. } | GameScreen::TeamData { .. } => None,
        }
    }

    /// Renders the current `256 x 240` frame as raw 6-bit 2C02 color indices
    /// (`0x00..=0x3F`) when [`Self::compose_ppu`] produces a `Ppu2C02` state.
    ///
    /// Returns `true` if `indices` was populated via `Ppu2C02`, or `false` if
    /// the current screen uses the non-2C02 fallback renderer.
    pub fn render_indexed(&self, indices: &mut [u8; NES_PIXEL_COUNT]) -> bool {
        let Some(ppu) = self.compose_ppu() else {
            return false;
        };
        ppu.render_indexed(indices, &self.league.chr_banks);
        true
    }

    /// Renders the current `256 x 240` NES PPU frame into `fb`.
    pub fn render(&self, fb: &mut FrameBuffer) {
        if let Some(retail) = self.retail_2c02() {
            if let GameScreen::Match { state, .. } = &self.screen {
                crate::retail_render::render_retail_match(
                    state,
                    retail,
                    &self.league.chr_banks,
                    fb,
                );
                return;
            }
            if let Some(ppu) = self.compose_ppu() {
                ppu.render(fb, &self.league.chr_banks);
                return;
            }
        }

        match &self.screen {
            GameScreen::Startup => self.render_startup(fb),
            GameScreen::PreseasonMode { cursor } => self.render_preseason_mode(fb, *cursor),
            GameScreen::PreseasonSelect {
                away_idx,
                home_idx,
                picking_home,
                control,
            } => self.render_preseason_select(fb, *away_idx, *home_idx, *picking_home, *control),
            GameScreen::SeasonHub {
                week,
                game_cursor,
                results,
                standings,
            } => self.render_season_hub(fb, *week, *game_cursor, results, standings),
            GameScreen::TeamData {
                team_idx,
                slot_cursor,
                show_playbook,
            } => self.render_team_data(fb, *team_idx, *slot_cursor, *show_playbook),
            GameScreen::Match { state, .. } => state.render(fb, &self.league.chr_banks),
        }
    }

    fn render_startup(&self, fb: &mut FrameBuffer) {
        match self.startup.stage() {
            StartStage::PowerOn | StartStage::Boot => {
                fb.clear(nes_color(0x0F));
            }
            StartStage::Intro | StartStage::IntroToTitle => {
                // Black stadium opening with animated player/ball flash
                fb.clear(nes_color(0x0F));
                for &(sx, sy, c) in &TITLE_STARS {
                    if ((self.frame as i32 / 8 + sx) & 3) != 0 {
                        fb.fill_rect(sx, sy, 2, 2, nes_color(c));
                    }
                }
                fb.draw_rounded_box(32, 74, 192, 82, nes_color(0x11), nes_color(0x30));
                fb.draw_text_centered(90, "AUDIBLE", nes_color(0x25));
                fb.draw_text_centered(108, "CLEAN-ROOM 8-BIT FOOTBALL", nes_color(0x30));
                fb.draw_text_centered(
                    126,
                    &format!("{} SEASON  RP2A03", self.league.year),
                    nes_color(0x28),
                );
                if (self.frame / 18).is_multiple_of(2) {
                    fb.draw_text_centered(176, "PRESS START", nes_color(0x30));
                }
            }
            StartStage::Title | StartStage::TitleToMenu => {
                // Authentic 02_title palette: black $0F background, twinkling stars,
                // magenta $25 header, bold white $30 emblem, red/blue/white star bar.
                fb.clear(nes_color(0x0F));
                for &(sx, sy, c) in &TITLE_STARS {
                    let twinkle = ((self.frame as i32 / 10 + sx + sy) % 5) != 0;
                    if twinkle {
                        let col = nes_color(c);
                        fb.fill_rect(sx, sy, 2, 2, col);
                        fb.set_pixel(sx - 1, sy, nes_color(0x30));
                        fb.set_pixel(sx + 2, sy, nes_color(0x30));
                    }
                }
                fb.draw_text_centered(34, "CLEAN-ROOM 8-BIT", nes_color(0x25));
                // Double-sized crisp NES title banner (centered at 12px/char)
                draw_scaled_text_2x(fb, 87, 56, "AUDIBLE", nes_color(0x30));
                draw_scaled_text_2x(fb, 81, 92, "FOOTBALL", nes_color(0x30));

                // *** START GAME *** row matching 02_title y=144
                let blink = (self.frame / 20).is_multiple_of(2);
                if blink {
                    fb.draw_text(54, 144, "*", nes_color(0x26));
                    fb.draw_text(62, 144, "*", nes_color(0x30));
                    fb.draw_text(70, 144, "*", nes_color(0x21));
                    fb.draw_text_centered(144, "START GAME", nes_color(0x30));
                    fb.draw_text(178, 144, "*", nes_color(0x21));
                    fb.draw_text(186, 144, "*", nes_color(0x30));
                    fb.draw_text(194, 144, "*", nes_color(0x26));
                }

                let pack_upper: String = self
                    .league
                    .pack_name
                    .to_ascii_uppercase()
                    .chars()
                    .take(30)
                    .collect();
                fb.draw_text_centered(178, &pack_upper, nes_color(0x30));
                fb.draw_text_centered(
                    196,
                    &format!("{} LEAGUE  MIT CLEAN-ROOM", self.league.year),
                    nes_color(0x30),
                );
                fb.draw_text_centered(212, "256X240  RP2A03 APU", nes_color(0x21));
            }
            StartStage::Menu | StartStage::Selected { .. } => {
                self.render_main_menu_backdrop(fb, true);
            }
        }
    }

    fn render_main_menu_backdrop(&self, fb: &mut FrameBuffer, draw_cursor: bool) {
        // Exact 03_main_menu NES palette: BG0 = $11 royal blue, $25 magenta, $30 white!
        let blue = nes_color(0x11);
        let white = nes_color(0x30);
        let pink = nes_color(0x25);
        fb.clear(blue);

        // Top header matching 03_main_menu (y=14..48, centered at 12px/char)
        draw_scaled_text_2x(fb, 87, 14, "AUDIBLE", pink);
        fb.draw_text_centered(38, "GRIDIRON LEAGUE", white);

        // Rounded white single-line box with year header embedded in top border (x=34..150, y=68..150)
        fb.draw_rounded_box(34, 68, 116, 82, blue, white);
        let box_hdr = format!("{} LEAGUE", self.league.year);
        fb.fill_rect(40, 64, (box_hdr.len() as i32) * 6 + 4, 9, blue);
        fb.draw_text(42, 65, &box_hdr, white);

        // 4 menu items at exact verified OAM sprite Y rows (0x50, 0x60, 0x70, 0x80)
        for (i, label) in MAIN_MENU_LABELS.iter().enumerate() {
            let y = 0x50 + (i as i32) * 0x10;
            fb.draw_text(48, y, label, white);
        }
        if draw_cursor
            && let Some(cursor) = self.startup.cursor()
            && !cursor.is_exited()
        {
            fb.draw_right_triangle(40, i32::from(cursor.sprite_y()), white);
        }

        // Clean-room league crest shield on right side (x=176..224, y=68..136)
        draw_league_crest(fb, 176, 68, &self.league.chr_banks);

        fb.draw_text_centered(216, "UP/DOWN: MOVE  A: SELECT  F1: HELP", white);
    }

    fn render_preseason_mode(&self, fb: &mut FrameBuffer, cursor: u8) {
        // Authentic 04_preseason_menu nested overlapping rounded box!
        self.render_main_menu_backdrop(fb, false);
        let blue = nes_color(0x11);
        let white = nes_color(0x30);

        fb.draw_rounded_box(42, 82, 114, 114, blue, white);
        fb.fill_rect(48, 78, 60, 9, blue);
        fb.draw_text(50, 79, "PRESEASON", white);

        let modes = [
            "MAN VS COM",
            "MAN VS MAN",
            "MAN VS COA",
            "COA VS COM",
            "COA VS COA",
            "COM VS COM",
        ];
        for (i, label) in modes.iter().enumerate() {
            let y = 98 + (i as i32) * 16;
            fb.draw_text(58, y, label, white);
        }
        fb.draw_right_triangle(48, 98 + i32::from(cursor % 6) * 16, white);
    }

    fn render_preseason_select(
        &self,
        fb: &mut FrameBuffer,
        away_idx: usize,
        home_idx: usize,
        picking_home: bool,
        control: ControlMode,
    ) {
        // Exact 05_after_a_1 / 07_after_a_2 28-team 3-column conference grid on $11 blue!
        let blue = nes_color(0x11);
        let white = nes_color(0x30);
        let pink = nes_color(0x25);
        let gold = nes_color(0x28);
        fb.clear(blue);

        fb.draw_text(16, 14, "PRESEASON", white);
        fb.draw_text(144, 14, "SELECT TEAM", gold);

        // Two conferences of 14 teams each arranged in 3 columns (5, 4, 5)
        for conf in 0..2usize {
            let header_y = if conf == 0 { 30 } else { 126 };
            let title = if conf == 0 { "CONF 1" } else { "CONF 2" };
            fb.draw_text(74, header_y, "*", white);
            fb.draw_text(82, header_y, "*", pink);
            fb.draw_text(90, header_y, "*", white);
            fb.draw_text(104, header_y, title, white);
            fb.draw_text(148, header_y, "*", white);
            fb.draw_text(156, header_y, "*", pink);
            fb.draw_text(164, header_y, "*", white);

            let base_team = conf * 14;
            let col_specs: [(usize, usize, i32); 3] = [(0, 5, 16), (5, 4, 96), (9, 5, 176)];
            for (offset, count, col_x) in col_specs {
                for r in 0..count {
                    let idx = base_team + offset + r;
                    if idx >= self.league.teams.len() {
                        continue;
                    }
                    let team = &self.league.teams[idx];
                    let y = header_y + 16 + (r as i32) * 16;
                    let kit = team.uniform.home;
                    fb.draw_mini_helmet(col_x, y - 2, nes_color(kit.jersey), nes_color(kit.pants));
                    let is_away = idx == away_idx;
                    let is_home = idx == home_idx && picking_home;
                    if is_away {
                        fb.fill_rect(col_x + 14, y - 1, 10, 9, pink);
                        fb.draw_text(col_x + 16, y, "1", white);
                    } else if is_home {
                        fb.fill_rect(col_x + 14, y - 1, 10, 9, pink);
                        fb.draw_text(col_x + 16, y, "2", white);
                    }
                    let text_col = if is_away || is_home { gold } else { white };
                    fb.draw_text(col_x + 26, y, &team.code, text_col);
                }
            }
        }

        // Bottom prompt strip (fits comfortably inside 256px width)
        let mode_short = match control {
            ControlMode::PlayerAway => "1P-COM",
            ControlMode::PlayerHome => "COM-1P",
            ControlMode::TwoPlayer => "1P-2P",
            ControlMode::PlayerVsCoach => "1P-COA",
            ControlMode::CoachAway => "COA-COM",
            ControlMode::CoachVsCoach => "COA-COA",
            ControlMode::CpuVsCpu => "COM-COM",
        };
        let prompt = if picking_home {
            format!("2P HOME {mode_short}  A:KICK  B:BACK")
        } else {
            format!("1P AWAY {mode_short}  A:PICK  B:BACK")
        };
        fb.draw_text_centered(224, &prompt, white);
    }

    fn render_season_hub(
        &self,
        fb: &mut FrameBuffer,
        week: usize,
        game_cursor: usize,
        results: &[Vec<Option<(u16, u16)>>],
        standings: &[Standing],
    ) {
        let blue = nes_color(0x11);
        let white = nes_color(0x30);
        let gold = nes_color(0x28);
        fb.clear(blue);
        fb.draw_rounded_box(8, 8, 240, 224, nes_color(0x0F), white);
        fb.draw_text_centered(
            18,
            &format!(
                "{} SEASON - WEEK {:02}/{}",
                self.league.year,
                week + 1,
                self.league.schedule.len()
            ),
            gold,
        );

        let games = self
            .league
            .schedule
            .get(week)
            .map_or(&[][..], Vec::as_slice);
        let page_start = (game_cursor / 10) * 10;
        let visible = games.iter().enumerate().skip(page_start).take(10);
        for (row, (idx, g)) in visible.enumerate() {
            let y = 38 + (row as i32) * 15;
            let away = &self.league.teams[usize::from(g.away)];
            let home = &self.league.teams[usize::from(g.home)];
            let sa = standings[usize::from(g.away)];
            let sh = standings[usize::from(g.home)];
            let sel = idx == game_cursor;
            if sel {
                fb.draw_right_triangle(16, y, white);
            }
            let score_str = match results
                .get(week)
                .and_then(|w| w.get(idx))
                .copied()
                .flatten()
            {
                Some((a, h)) => format!("{a:2}-{h:2}"),
                None => " VS  ".to_owned(),
            };
            let line = format!(
                "{}({}-{}) {} {}({}-{})",
                away.code, sa.wins, sa.losses, score_str, home.code, sh.wins, sh.losses
            );
            fb.draw_text(26, y, &line, if sel { gold } else { white });
        }

        fb.draw_text_centered(196, "L/R: WEEK  A: PLAY  SEL: SIM WK", nes_color(0x2A));
        fb.draw_text_centered(210, "B: RETURN TO GAME SELECT", white);
    }

    fn render_team_data(
        &self,
        fb: &mut FrameBuffer,
        team_idx: usize,
        slot_cursor: usize,
        show_playbook: bool,
    ) {
        let blue = nes_color(0x11);
        let white = nes_color(0x30);
        let gold = nes_color(0x28);
        fb.clear(blue);
        fb.draw_rounded_box(8, 8, 240, 224, nes_color(0x0F), white);
        let team = &self.league.teams[team_idx];
        let kit = team.uniform.home;
        fb.draw_mini_helmet(18, 16, nes_color(kit.jersey), nes_color(kit.pants));
        if !self.league.chr_banks.is_empty() {
            let pal = [blue, nes_color(kit.jersey), nes_color(kit.pants), white];
            let bank = team_idx % 16;
            fb.blit_chr_tile(&self.league.chr_banks, bank, 0, 224, 14, pal, false, false);
            fb.blit_chr_tile(&self.league.chr_banks, bank, 1, 232, 14, pal, false, false);
            fb.blit_chr_tile(&self.league.chr_banks, bank, 16, 224, 22, pal, false, false);
            fb.blit_chr_tile(&self.league.chr_banks, bank, 17, 232, 22, pal, false, false);
        }
        fb.draw_text_centered(
            18,
            &format!("< {} ({}/{}) >", team.name, team_idx + 1, LEAGUE_TEAMS),
            gold,
        );
        fb.draw_text_centered(
            30,
            &format!(
                "{} | {}",
                team.offense_style.label(),
                team.base_formation.label()
            ),
            nes_color(0x21),
        );

        if show_playbook {
            fb.draw_text_centered(48, "PLAYBOOK (4 RUN / 4 PASS)", nes_color(0x2A));
            for slot in 0..8usize {
                let y = 64 + (slot as i32) * 16;
                let play = self.league.team_play(team_idx, slot);
                let kind = if play.is_pass { "PASS" } else { "RUN " };
                fb.draw_text(22, y, &format!("{kind} {}: {}", slot + 1, play.name), white);
            }
        } else {
            fb.draw_text(18, 46, "POS #  NAME          MS RP HP", nes_color(0x2A));
            let start = (slot_cursor / 9) * 9;
            for (row, slot) in (start..ROSTER_SLOTS).take(9).enumerate() {
                let y = 60 + (row as i32) * 14;
                let p = team.player(slot);
                let sel = slot == slot_cursor;
                if sel {
                    fb.fill_rect(14, y - 1, 228, 10, blue);
                }
                let name: String = p.display_name().chars().take(12).collect();
                let line = format!(
                    "{:<4}{:02} {:<12} {:3}{:3}{:3}",
                    POSITION_LABELS[slot],
                    p.jersey,
                    name,
                    p.max_speed,
                    p.rushing_power,
                    p.hitting_power,
                );
                fb.draw_text(18, y, &line, if sel { gold } else { white });
            }
        }

        fb.draw_text_centered(
            198,
            if show_playbook {
                "L/R: TEAM  A: ROSTER  B: BACK"
            } else {
                "L/R: TEAM  U/D: SLOT  A: PLAYS"
            },
            nes_color(0x2A),
        );
        let _ = (NES_WIDTH, NES_HEIGHT);
    }
}

/// Draws clean-room 2x-scaled block letters for the title and menu headers.
fn draw_scaled_text_2x(fb: &mut FrameBuffer, x: i32, y: i32, text: &str, color: [u8; 3]) {
    let mut scratch = FrameBuffer::new();
    scratch.draw_text(0, 0, text, [255, 255, 255]);
    let w = (text.chars().count() as i32) * 6;
    let raw = scratch.as_rgb24();
    for sy in 0..7i32 {
        for sx in 0..w.min(NES_WIDTH as i32) {
            let off = (sy as usize * NES_WIDTH + sx as usize) * 3;
            if raw[off] != 0 {
                fb.fill_rect(x + sx * 2, y + sy * 2, 2, 2, color);
            }
        }
    }
}

/// Draws a clean-room football crest shield on the right side of the main menu,
/// compositing mounted CHR tiles when a content pack supplies CHR banks.
fn draw_league_crest(fb: &mut FrameBuffer, x: i32, y: i32, chr_banks: &[u8]) {
    let white = nes_color(0x30);
    let blue = nes_color(0x11);
    let pink = nes_color(0x25);
    let gold = nes_color(0x28);
    let black = nes_color(0x0F);

    // Drop shadow
    fb.fill_rect(x + 8, y + 12, 42, 46, black);
    fb.fill_rect(x + 14, y + 58, 30, 8, black);
    // Shield outline & interior
    fb.fill_rect(x, y + 4, 44, 46, white);
    fb.fill_rect(x + 6, y + 50, 32, 8, white);
    fb.fill_rect(x + 14, y + 58, 16, 6, white);
    fb.fill_rect(x + 2, y + 6, 40, 18, blue);
    fb.fill_rect(x + 2, y + 26, 40, 22, white);
    fb.fill_rect(x + 8, y + 48, 28, 8, white);
    // Pigskin icon in top half
    fb.draw_football_cursor(x + 18, y + 11);
    // Stars flanking football
    for (sx, sy) in [(6, 10), (12, 10), (32, 10), (38, 10), (6, 18), (38, 18)] {
        fb.fill_rect(x + sx, y + sy, 2, 2, white);
    }
    if !chr_banks.is_empty() {
        let pal = [white, blue, pink, gold];
        fb.blit_chr_tile(chr_banks, 0, 0, x + 14, y + 29, pal, false, false);
        fb.blit_chr_tile(chr_banks, 0, 1, x + 22, y + 29, pal, false, false);
        fb.blit_chr_tile(chr_banks, 0, 16, x + 14, y + 37, pal, false, false);
        fb.blit_chr_tile(chr_banks, 0, 17, x + 22, y + 37, pal, false, false);
    } else {
        // Bold clean-room "AUD" lettering when no CHR pack is mounted
        fb.draw_text(x + 13, y + 34, "AUD", pink);
    }
}
