//! `256 x 240` NES PPU field, top HUD scoreboard, stadium crowd strip, coin toss,
//! 2x4 green playbook screen, and box score rendering aligned with the `jgenesis`
//! NES oracle layouts and palettes.

use super::{
    FIELD_HEIGHT_PX, FIELD_TOP_PX, LEFT_GOAL_X, MatchPhase, MatchState, RIGHT_GOAL_X, TeamSide,
    TeamStats,
};
use crate::league::TeamData;
use crate::ppu::{FrameBuffer, NES_WIDTH, nes_color};

impl MatchState {
    /// Renders the active match frame into the `256 x 240` NES framebuffer,
    /// compositing mounted `chr_banks` tiles when a content pack supplies them.
    pub fn render(&self, fb: &mut FrameBuffer, chr_banks: &[u8]) {
        if matches!(self.phase, MatchPhase::FinalScore) {
            self.render_final_score(fb);
            return;
        }
        if matches!(self.phase, MatchPhase::CoinToss { .. }) {
            self.render_coin_toss(fb, chr_banks);
            return;
        }
        if let MatchPhase::PlayCall {
            offense,
            cursor,
            defense_call,
            ..
        } = self.phase
        {
            self.render_play_call(fb, offense, cursor, defense_call);
            self.render_mod_banner(fb);
            if self.paused {
                fb.draw_rounded_box(76, 100, 104, 36, nes_color(0x0F), nes_color(0x30));
                fb.draw_text_centered(110, "PAUSED", nes_color(0x28));
                fb.draw_text_centered(122, "START TO RESUME", nes_color(0x30));
            }
            return;
        }

        // 1. Top pure-black NES HUD (`y = 0..32`)
        self.render_scoreboard(fb);

        // 2. Animated stadium crowd & sideline cheerleader strip (`y = 32..48`)
        self.render_crowd_strip(fb);

        // 3. Solid `$1A` green scrolling 120-yard field (`y = 48..224`)
        self.render_field(fb, chr_banks);

        // 4. All 22 players sorted by Y coordinate (classic NES OAM painter order)
        let mut order: Vec<usize> = (0..self.actors.len()).collect();
        order.sort_by(|&a, &b| self.actors[a].y.total_cmp(&self.actors[b].y));
        for idx in order {
            let a = self.actors[idx];
            let kit = self.kit(a.side);
            let px = self.yard_to_px_x(a.x);
            let py = Self::yard_to_px_y(a.y);
            let is_ctrl = self.is_controlled_actor(idx, a.side);
            let is_target = matches!(
                self.phase,
                MatchPhase::LivePlay {
                    is_pass: true,
                    pass_thrown: false,
                    ..
                }
            ) && idx == self.pass_target;
            fb.draw_player_sprite(
                px,
                py,
                nes_color(kit.jersey),
                nes_color(kit.pants),
                nes_color(kit.skin),
                self.ball.carrier == Some(idx),
                false,
                is_target,
                a.facing_right,
                a.anim_tick / 5,
                a.dive_timer > 0,
            );
            // Authentic NES `1` / `2` overhead player marker (`18_kickoff_field` / `21_on_field_presnap`)
            if is_ctrl {
                let digit = if a.side == TeamSide::Away { '1' } else { '2' };
                fb.draw_player_badge(px, py - 18, digit, nes_color(0x21));
            }
        }

        // 5. Airborne football & off-screen direction indicator
        if self.ball.in_flight {
            let bx = self.yard_to_px_x(self.ball.x);
            let by = Self::yard_to_px_y(self.ball.y);
            let h = (self.ball.z * 5.0).round() as i32;
            fb.draw_football(bx, by, h);
        }
        let target_x = self.yard_to_px_x(self.ball.x);
        if target_x > (NES_WIDTH as i32) - 4 {
            fb.draw_right_triangle(246, 132, nes_color(0x21));
        }

        // 6. Bottom pure-black overscan/status band (`y = 224..240`)
        fb.fill_rect(0, 224, NES_WIDTH as i32, 16, nes_color(0x0F));
        let hint = match self.phase {
            MatchPhase::PreSnap { .. } => "A: HIKE   START: PAUSE",
            MatchPhase::LivePlay {
                is_pass: true,
                pass_thrown: false,
                ..
            } => "A: PASS  B: TARGET  DPAD: MOVE",
            MatchPhase::LivePlay { .. } | MatchPhase::KickoffReturn { .. } => {
                "DPAD: RUN  A: BURST/TACKLE  B: DIVE"
            }
            MatchPhase::KickoffMeter { .. } | MatchPhase::KickMeter { .. } => "PRESS A TO KICK!",
            _ => "",
        };
        if !hint.is_empty() {
            fb.draw_text_centered(229, hint, nes_color(0x30));
        }

        // 7. Phase-specific and pause overlays
        self.render_overlays(fb);
    }

    /// Draws active pre-snap read banner, play-outcome banners, and pause modal.
    pub(crate) fn render_overlays(&self, fb: &mut FrameBuffer) {
        match &self.phase {
            MatchPhase::PreSnap { play_guessed, .. } => {
                if *play_guessed {
                    fb.draw_rounded_box(50, 56, 156, 20, nes_color(0x0F), nes_color(0x25));
                    fb.draw_text_centered(63, "DEFENSE READ PLAY!", nes_color(0x25));
                }
            }
            MatchPhase::Banner { title, detail, .. } => {
                fb.draw_rounded_box(24, 96, 208, 52, nes_color(0x0F), nes_color(0x30));
                fb.draw_text_centered(108, title, nes_color(0x28));
                fb.draw_text_centered(126, detail, nes_color(0x30));
            }
            _ => {}
        }

        self.render_mod_banner(fb);

        if self.paused {
            fb.draw_rounded_box(76, 100, 104, 36, nes_color(0x0F), nes_color(0x30));
            fb.draw_text_centered(110, "PAUSED", nes_color(0x28));
            fb.draw_text_centered(122, "START TO RESUME", nes_color(0x30));
        }
    }

    fn render_mod_banner(&self, fb: &mut FrameBuffer) {
        if let Some((title, detail, _)) = &self.mod_banner {
            fb.draw_rounded_box(24, 52, 208, 30, nes_color(0x0F), nes_color(0x21));
            fb.draw_text_centered(58, title, nes_color(0x28));
            fb.draw_text_centered(70, detail, nes_color(0x30));
        }
    }

    fn render_coin_toss(&self, fb: &mut FrameBuffer, chr_banks: &[u8]) {
        // Authentic 12/13/14 split stadium coin toss screen!
        let sky = nes_color(0x21);
        let white = nes_color(0x30);
        let grass = nes_color(0x1A);
        let black = nes_color(0x0F);

        fb.fill_rect(0, 0, NES_WIDTH as i32, 62, sky);
        // Fluffy NES clouds
        for (cx, cy, w) in [
            (32, 8, 36),
            (128, 22, 26),
            (194, 8, 42),
            (12, 38, 18),
            (168, 38, 20),
        ] {
            fb.fill_rect(cx, cy + 2, w, 8, white);
            fb.fill_rect(cx + 4, cy, w - 8, 12, white);
        }
        // Stadium roof & miniature scoreboard
        fb.fill_rect(0, 58, NES_WIDTH as i32, 34, nes_color(0x00));
        fb.fill_rect(0, 58, NES_WIDTH as i32, 3, white);
        fb.fill_rect(112, 48, 32, 16, black);
        fb.stroke_rect(112, 48, 32, 16, white);
        if !chr_banks.is_empty() {
            let pal = [black, nes_color(0x28), nes_color(0x25), white];
            fb.blit_chr_tile(chr_banks, 0, 0, 120, 52, pal, false, false);
            fb.blit_chr_tile(chr_banks, 0, 1, 128, 52, pal, false, false);
        }
        // Flag poles above stadium scoreboard
        for fx in [116, 124, 132, 140] {
            fb.fill_rect(fx, 40, 1, 8, black);
            fb.fill_rect(fx + 1, 40, 4, 3, white);
        }
        // Animated multi-color crowd bleachers
        for row in 0..2 {
            let y0 = 64 + row * 14;
            for x in (4..252).step_by(4) {
                let col = match ((x / 4) + row + (self.frame as i32 / 12)) % 4 {
                    0 => nes_color(0x25),
                    1 => nes_color(0x28),
                    2 => white,
                    _ => nes_color(0x11),
                };
                fb.fill_rect(x, y0, 3, 9, col);
            }
        }
        // Green turf strip + captains + referee (`y = 92..114`)
        fb.fill_rect(0, 92, NES_WIDTH as i32, 22, grass);
        let ak = self.away.uniform.away;
        let hk = self.home.uniform.home;
        fb.draw_player_sprite(
            96,
            96,
            nes_color(ak.jersey),
            nes_color(ak.pants),
            nes_color(ak.skin),
            false,
            false,
            false,
            true,
            0,
            false,
        );
        // Referee center (black & white stripes)
        fb.draw_player_sprite(
            128,
            95,
            white,
            black,
            nes_color(0x27),
            false,
            false,
            false,
            false,
            0,
            false,
        );
        fb.draw_player_sprite(
            160,
            96,
            nes_color(hk.jersey),
            nes_color(hk.pants),
            nes_color(hk.skin),
            false,
            false,
            false,
            false,
            0,
            false,
        );

        // Pure-black bottom half (`y = 114..240`)
        fb.fill_rect(0, 114, NES_WIDTH as i32, 126, black);
        fb.draw_text_centered(126, "COIN TOSS", white);
        fb.draw_text(44, 146, "1P", white);
        fb.draw_text(184, 146, "2P", white);
        fb.draw_text(20, 162, &self.away.name, white);
        fb.draw_text_centered(166, "VS", white);
        fb.draw_text(154, 162, &self.home.name, white);

        let receiver = self.first_half_kicker.other();
        fb.draw_text_centered(
            188,
            &format!("{} CHOOSE TO RETURN", self.team(receiver).code),
            nes_color(0x28),
        );
        fb.draw_text_centered(212, "PRESS A FOR KICKOFF", nes_color(0x21));
    }

    fn render_scoreboard(&self, fb: &mut FrameBuffer) {
        let black = nes_color(0x0F);
        let white = nes_color(0x30);
        let blue = nes_color(0x21);
        let pink = nes_color(0x25);
        fb.fill_rect(0, 0, NES_WIDTH as i32, 32, black);

        // Left: active Away player (`##-LASTNAME`)
        let away_label = self.active_side_player_label(TeamSide::Away);
        fb.draw_text(6, 14, &away_label, white);

        // Kickoff / FG / Punt power meter lives right inside the top bar (`18_kickoff_field`)!
        match self.phase {
            MatchPhase::KickoffMeter { meter, .. } | MatchPhase::KickMeter { meter, .. } => {
                fb.stroke_rect(134, 14, 102, 10, white);
                let fill_w = i32::from(meter).clamp(0, 98);
                fb.fill_rect(136, 16, fill_w, 6, blue);
                if fill_w >= 2 {
                    fb.fill_rect(136 + fill_w - 2, 16, 2, 6, pink);
                }
                // Sweet-spot tick at 50% for FG/PAT
                if matches!(self.phase, MatchPhase::KickMeter { is_fg: true, .. }) {
                    fb.fill_rect(184, 12, 2, 14, nes_color(0x28));
                }
                return;
            }
            _ => {}
        }

        // Center bracketed clock + score (`[  5:00  ]` over `0-0`)
        fb.fill_rect(96, 12, 3, 18, blue);
        fb.fill_rect(99, 14, 3, 14, pink);
        fb.fill_rect(147, 14, 3, 14, pink);
        fb.fill_rect(150, 12, 3, 18, blue);

        let mins = self.clock_seconds / 60;
        let secs = self.clock_seconds % 60;
        fb.draw_text(108, 12, &format!("{mins}:{secs:02}"), white);
        fb.draw_text(
            108,
            22,
            &format!("{}-{}", self.away_stats.score, self.home_stats.score),
            white,
        );

        // Right: active Home player (`##-LASTNAME`)
        let home_label = self.active_side_player_label(TeamSide::Home);
        fb.draw_text(158, 14, &home_label, white);
    }

    pub(crate) fn active_side_player_label(&self, side: TeamSide) -> String {
        let slot = if let Some(ci) = self.ball.carrier
            && let Some(a) = self.actors.get(ci)
            && a.side == side
        {
            a.roster_slot
        } else if let Some(a) = self.actors.get(self.user_actor)
            && a.side == side
        {
            a.roster_slot
        } else if let Some(a) = self.actors.get(self.defense_user_actor)
            && a.side == side
        {
            a.roster_slot
        } else if side == TeamSide::Away {
            0
        } else {
            21
        };
        let p = self.team(side).player(slot);
        let name: String = p.last_name.chars().take(10).collect();
        format!("{:02}-{name}", p.jersey)
    }

    fn render_crowd_strip(&self, fb: &mut FrameBuffer) {
        let white = nes_color(0x30);
        let pink = nes_color(0x25);
        let blue = nes_color(0x21);
        let tan = nes_color(0x27);
        let black = nes_color(0x0F);

        fb.fill_rect(0, 32, NES_WIDTH as i32, 16, white);
        fb.fill_rect(0, 46, NES_WIDTH as i32, 2, black);
        let scroll_off = (self.camera_x * 8.0) as i32;
        for i in 0..34 {
            let x = i * 8 - (scroll_off.rem_euclid(8));
            let wave = ((self.frame as i32 / 10 + i) % 3) == 0;
            let shirt = match (i + scroll_off / 8).rem_euclid(4) {
                0 => pink,
                1 => blue,
                2 => tan,
                _ => nes_color(0x1A),
            };
            // Fan head & jersey
            fb.fill_rect(x + 2, 33 + i32::from(wave), 4, 3, tan);
            fb.fill_rect(x + 1, 36 + i32::from(wave), 6, 6, shirt);
            // Pink bleacher wall
            fb.fill_rect(x, 42, 7, 4, pink);
            fb.fill_rect(x + 7, 42, 1, 4, black);
        }
    }

    fn render_field(&self, fb: &mut FrameBuffer, chr_banks: &[u8]) {
        let turf = nes_color(0x1A);
        let white = nes_color(0x30);
        let blue = nes_color(0x11);

        // Solid classic `$1A` NES turf green
        fb.fill_rect(0, FIELD_TOP_PX, NES_WIDTH as i32, FIELD_HEIGHT_PX, turf);

        // Team-colored endzones (`0..10` and `110..120`)
        let ez_l0 = self.yard_to_px_x(0.0);
        let ez_l1 = self.yard_to_px_x(LEFT_GOAL_X);
        if ez_l1 > 0 {
            let bg = nes_color(self.away.uniform.home.jersey);
            fb.fill_rect(ez_l0, FIELD_TOP_PX, ez_l1 - ez_l0, FIELD_HEIGHT_PX, bg);
            if !chr_banks.is_empty() {
                let bank = usize::from(self.away.id) % 16;
                let pal = [
                    bg,
                    nes_color(self.away.uniform.home.pants),
                    white,
                    nes_color(0x28),
                ];
                let cx = ez_l0 + (ez_l1 - ez_l0) / 2 - 8;
                let cy = FIELD_TOP_PX + FIELD_HEIGHT_PX / 2 - 8;
                fb.blit_chr_tile(chr_banks, bank, 0, cx, cy, pal, false, false);
                fb.blit_chr_tile(chr_banks, bank, 1, cx + 8, cy, pal, false, false);
                fb.blit_chr_tile(chr_banks, bank, 16, cx, cy + 8, pal, false, false);
                fb.blit_chr_tile(chr_banks, bank, 17, cx + 8, cy + 8, pal, false, false);
            }
        }
        let ez_r0 = self.yard_to_px_x(RIGHT_GOAL_X);
        let ez_r1 = self.yard_to_px_x(120.0);
        if ez_r0 < NES_WIDTH as i32 {
            let bg = nes_color(self.home.uniform.home.jersey);
            fb.fill_rect(ez_r0, FIELD_TOP_PX, ez_r1 - ez_r0, FIELD_HEIGHT_PX, bg);
            if !chr_banks.is_empty() {
                let bank = usize::from(self.home.id) % 16;
                let pal = [
                    bg,
                    nes_color(self.home.uniform.home.pants),
                    white,
                    nes_color(0x28),
                ];
                let cx = ez_r0 + (ez_r1 - ez_r0) / 2 - 8;
                let cy = FIELD_TOP_PX + FIELD_HEIGHT_PX / 2 - 8;
                fb.blit_chr_tile(chr_banks, bank, 0, cx, cy, pal, false, false);
                fb.blit_chr_tile(chr_banks, bank, 1, cx + 8, cy, pal, false, false);
                fb.blit_chr_tile(chr_banks, bank, 16, cx, cy + 8, pal, false, false);
                fb.blit_chr_tile(chr_banks, bank, 17, cx + 8, cy + 8, pal, false, false);
            }
        }
        // Midfield 50-yard mounted CHR emblem when visible
        if !chr_banks.is_empty() {
            let mid_x = self.yard_to_px_x(60.0);
            if mid_x > -16 && mid_x < NES_WIDTH as i32 + 16 {
                let pal = [turf, blue, white, nes_color(0x25)];
                let cy = FIELD_TOP_PX + FIELD_HEIGHT_PX / 2 - 8;
                fb.blit_chr_tile(chr_banks, 0, 0, mid_x - 8, cy, pal, false, false);
                fb.blit_chr_tile(chr_banks, 0, 1, mid_x, cy, pal, false, false);
                fb.blit_chr_tile(chr_banks, 0, 16, mid_x - 8, cy + 8, pal, false, false);
                fb.blit_chr_tile(chr_banks, 0, 17, mid_x, cy + 8, pal, false, false);
            }
        }

        // Top and bottom white sideline stripes
        fb.fill_rect(0, FIELD_TOP_PX + 6, NES_WIDTH as i32, 1, white);
        fb.fill_rect(
            0,
            FIELD_TOP_PX + FIELD_HEIGHT_PX - 6,
            NES_WIDTH as i32,
            1,
            white,
        );

        // Authentic 4-row 1-yard hash marks across the 100-yard field (`18_kickoff_field`)
        let hash_rows = [
            FIELD_TOP_PX + 7,
            FIELD_TOP_PX + 68,
            FIELD_TOP_PX + 104,
            FIELD_TOP_PX + FIELD_HEIGHT_PX - 9,
        ];
        for yd in 11..110 {
            let px = self.yard_to_px_x(yd as f32);
            if px >= 0 && px < NES_WIDTH as i32 {
                for &hy in &hash_rows {
                    fb.fill_rect(px, hy, 1, 3, white);
                }
            }
        }

        // 5-yard white lines & yard numbers (`10..=110`), with iconic blue+white 50-yard line
        for yd in (10..=110).step_by(5) {
            let px = self.yard_to_px_x(yd as f32);
            if px >= -2 && px <= NES_WIDTH as i32 + 2 {
                if yd == 60 {
                    fb.fill_rect(px - 1, FIELD_TOP_PX + 6, 3, FIELD_HEIGHT_PX - 12, white);
                    fb.fill_rect(px, FIELD_TOP_PX + 6, 1, FIELD_HEIGHT_PX - 12, blue);
                } else {
                    let thick = if yd == 10 || yd == 110 { 2 } else { 1 };
                    fb.fill_rect(px, FIELD_TOP_PX + 6, thick, FIELD_HEIGHT_PX - 12, white);
                }
                if yd > 10 && yd < 110 && yd % 10 == 0 {
                    let display_yd = if yd <= 60 { yd - 10 } else { 110 - yd };
                    let label = format!("{display_yd}");
                    fb.draw_text(px - 6, FIELD_TOP_PX + 18, &label, white);
                    fb.draw_text(px - 6, FIELD_TOP_PX + FIELD_HEIGHT_PX - 26, &label, white);
                }
            }
        }

        // Goal posts in each endzone
        for gx in [2.0_f32, 118.0_f32] {
            let px = self.yard_to_px_x(gx);
            let mid = FIELD_TOP_PX + FIELD_HEIGHT_PX / 2;
            fb.fill_rect(px, mid - 20, 2, 40, nes_color(0x28));
            fb.fill_rect(px - 2, mid - 20, 6, 2, nes_color(0x28));
            fb.fill_rect(px - 2, mid + 18, 6, 2, nes_color(0x28));
        }

        // Subtle LOS & 1st-down markers on scrimmage plays
        if !matches!(
            self.phase,
            MatchPhase::CoinToss { .. }
                | MatchPhase::KickoffMeter { .. }
                | MatchPhase::KickoffReturn { .. }
        ) {
            let los_px = self.yard_to_px_x(self.los_x);
            fb.fill_rect(
                los_px,
                FIELD_TOP_PX + 7,
                1,
                FIELD_HEIGHT_PX - 14,
                nes_color(0x21),
            );
            let fd_px = self.yard_to_px_x(self.first_down_x);
            fb.fill_rect(
                fd_px,
                FIELD_TOP_PX + 7,
                1,
                FIELD_HEIGHT_PX - 14,
                nes_color(0x28),
            );
        }
    }

    fn render_play_call(
        &self,
        fb: &mut FrameBuffer,
        offense: TeamSide,
        cursor: u8,
        defense_call: u8,
    ) {
        // Exact 23_after_tackle / 24_play_select_screen 2x4 green playbook layout!
        let black = nes_color(0x0F);
        let white = nes_color(0x30);
        let turf = nes_color(0x1A);
        let pink = nes_color(0x25);
        let blue = nes_color(0x21);
        let gold = nes_color(0x28);

        fb.clear(black);

        // Top bar (`y = 0..36`): Team codes, SELECT/READY status, bracketed clock/score
        fb.draw_text(8, 12, &self.away.code, white);
        fb.draw_text(168, 12, &self.home.code, white);
        let blink = (self.frame / 16).is_multiple_of(2);
        if self.control.is_human(TeamSide::Away) {
            if blink {
                fb.draw_text(22, 22, "SELECT", blue);
            }
            fb.draw_text(176, 22, "READY", pink);
        } else {
            fb.draw_text(22, 22, "READY", pink);
            if blink {
                fb.draw_text(176, 22, "SELECT", blue);
            }
        }
        fb.fill_rect(96, 12, 3, 18, blue);
        fb.fill_rect(99, 14, 3, 14, pink);
        fb.fill_rect(147, 14, 3, 14, pink);
        fb.fill_rect(150, 12, 3, 18, blue);
        let mins = self.clock_seconds / 60;
        let secs = self.clock_seconds % 60;
        fb.draw_text(108, 12, &format!("{mins}:{secs:02}"), white);
        fb.draw_text(
            108,
            22,
            &format!("{}-{}", self.away_stats.score, self.home_stats.score),
            white,
        );

        // Left vertical pink brackets (`RUN` top, `PASS` bottom)
        fb.fill_rect(8, 38, 10, 2, pink);
        fb.fill_rect(8, 38, 2, 22, pink);
        fb.draw_text(6, 64, "R", white);
        fb.draw_text(6, 73, "U", white);
        fb.draw_text(6, 82, "N", white);
        fb.fill_rect(8, 94, 2, 30, pink);
        fb.fill_rect(8, 122, 10, 2, pink);

        fb.fill_rect(8, 128, 10, 2, pink);
        fb.fill_rect(8, 128, 2, 18, pink);
        fb.draw_text(6, 149, "P", white);
        fb.draw_text(6, 158, "A", white);
        fb.draw_text(6, 167, "S", white);
        fb.draw_text(6, 176, "S", white);
        fb.fill_rect(8, 188, 2, 20, pink);
        fb.fill_rect(8, 206, 10, 2, pink);

        // 2x4 green play diagram cards (`x = 20..244`, 4 cols x 56px, 2 rows x 84px)
        let human_off = self.control.calls_plays(offense);
        let active = if human_off { cursor } else { defense_call };
        let carrier_name: String = self
            .team(offense)
            .player(2)
            .last_name
            .chars()
            .take(8)
            .collect();

        for slot in 0..8u8 {
            let row = slot / 4;
            let col = slot % 4;
            let x = 20 + i32::from(col) * 56;
            let y = if row == 0 { 38 } else { 126 };
            let h = if row == 0 { 86 } else { 82 };
            let selected = active == slot;
            let border = if selected { gold } else { white };
            fb.fill_rect(x, y, 54, h, turf);
            fb.stroke_rect(x, y, 54, h, border);

            let diagram_y = if row == 0 {
                // Black carrier/play header bar inside top of Run cards
                fb.fill_rect(x + 1, y + 1, 52, 11, black);
                fb.fill_rect(x + 1, y + 12, 52, 1, white);
                let play = self.play_for(offense, slot);
                let hdr: String = if !carrier_name.is_empty() && col != 1 {
                    carrier_name.clone()
                } else {
                    play.name.chars().take(8).collect()
                };
                fb.draw_text(x + 3, y + 3, &hdr, white);
                y + 16
            } else {
                y + 6
            };

            // White offensive line dots + pink route arrows matching `23_after_tackle`
            let ol_x = x + 24;
            for ol in 0..5 {
                fb.fill_rect(ol_x, diagram_y + 12 + ol * 5, 3, 3, white);
            }
            // QB & RB dots
            fb.fill_rect(ol_x + 8, diagram_y + 22, 3, 3, white);
            fb.fill_rect(ol_x + 16, diagram_y + 22, 3, 3, white);
            // Wideouts
            fb.fill_rect(ol_x + 1, diagram_y + 4, 3, 3, white);
            fb.fill_rect(ol_x + 1, diagram_y + 42, 3, 3, white);

            let route_col = if selected { gold } else { pink };
            if row == 0 {
                // Run arrow variations per column
                match col {
                    0 => {
                        fb.fill_rect(ol_x + 4, diagram_y + 23, 12, 2, route_col);
                        fb.fill_rect(ol_x + 14, diagram_y + 25, 2, 10, route_col);
                        fb.fill_rect(ol_x + 4, diagram_y + 34, 12, 2, route_col);
                    }
                    1 => {
                        fb.fill_rect(ol_x - 10, diagram_y + 22, 26, 2, route_col);
                    }
                    2 => {
                        fb.fill_rect(ol_x - 8, diagram_y + 14, 22, 2, route_col);
                        fb.fill_rect(ol_x + 12, diagram_y + 16, 2, 10, route_col);
                    }
                    _ => {
                        fb.fill_rect(ol_x - 8, diagram_y + 16, 24, 2, route_col);
                        fb.fill_rect(ol_x - 8, diagram_y + 24, 18, 2, route_col);
                    }
                }
            } else {
                // Pass routes per column
                fb.fill_rect(x + 6, diagram_y + 5, 18, 2, route_col);
                fb.fill_rect(x + 6, diagram_y + 43, 18, 2, route_col);
                match col {
                    0 | 2 => {
                        fb.fill_rect(x + 10, diagram_y + 16, 14, 2, route_col);
                        fb.fill_rect(x + 10, diagram_y + 34, 12, 2, route_col);
                    }
                    _ => {
                        fb.fill_rect(x + 12, diagram_y + 12, 12, 2, route_col);
                        fb.fill_rect(x + 14, diagram_y + 32, 12, 2, route_col);
                    }
                }
            }

            // Mini NES controller icon at bottom of each play card
            let pad_accent = if selected { gold } else { pink };
            fb.draw_mini_pad_badge(x + 11, y + h - 14, col, row == 1, pad_accent);
        }

        // Bottom strip (`y = 212..232`): `1 DOWN 10` | mini green field `<20 <50> 20>` | `1 QTR`
        if human_off && cursor >= 8 {
            let st_label = if cursor == 8 {
                "SPECIAL: > PUNT <   FIELD GOAL"
            } else {
                "SPECIAL:   PUNT   > FIELD GOAL <"
            };
            fb.draw_text_centered(216, st_label, gold);
        } else {
            let to_go = ((self.first_down_x - self.los_x) * offense.dir())
                .round()
                .max(1.0) as i32;
            fb.draw_text(14, 214, &format!("{} DOWN {:2}", self.down, to_go), white);

            // Mini field diagram (`x = 80..192, y = 212..226`)
            fb.fill_rect(80, 212, 112, 14, turf);
            fb.fill_rect(81, 213, 6, 12, pink);
            fb.fill_rect(185, 213, 6, 12, pink);
            fb.stroke_rect(80, 212, 112, 14, white);
            for gx in (87..=185).step_by(14) {
                fb.fill_rect(gx, 213, 1, 12, white);
            }
            let ball_frac = ((self.los_x - LEFT_GOAL_X) / 100.0).clamp(0.0, 1.0);
            let ball_mx = 87 + (ball_frac * 98.0).round() as i32;
            fb.fill_rect(ball_mx - 1, 215, 3, 8, gold);

            fb.draw_text(204, 214, &format!("{} QTR", self.quarter.min(4)), white);
        }
    }

    fn render_final_score(&self, fb: &mut FrameBuffer) {
        let blue = nes_color(0x11);
        let black = nes_color(0x0F);
        let white = nes_color(0x30);
        let gold = nes_color(0x28);
        fb.clear(blue);
        fb.draw_rounded_box(12, 14, 232, 212, black, white);
        fb.draw_text_centered(26, "FINAL BOX SCORE", gold);
        fb.draw_text(28, 48, "TEAM   Q1 Q2 Q3 Q4  TOT", nes_color(0x2A));
        let draw_row = |fb: &mut FrameBuffer, y: i32, team: &TeamData, st: &TeamStats| {
            let line = format!(
                "{:<4}   {:2} {:2} {:2} {:2}   {:2}",
                team.code,
                st.quarter_points[0],
                st.quarter_points[1],
                st.quarter_points[2],
                st.quarter_points[3],
                st.score,
            );
            fb.draw_text(28, y, &line, white);
        };
        draw_row(fb, 64, &self.away, &self.away_stats);
        draw_row(fb, 78, &self.home, &self.home_stats);

        fb.draw_text(28, 106, "STATS          AWAY  HOME", nes_color(0x2A));
        fb.draw_text(
            28,
            122,
            &format!(
                "RUSH YDS      {:4}  {:4}",
                self.away_stats.rush_yards, self.home_stats.rush_yards
            ),
            white,
        );
        fb.draw_text(
            28,
            136,
            &format!(
                "PASS YDS      {:4}  {:4}",
                self.away_stats.pass_yards, self.home_stats.pass_yards
            ),
            white,
        );
        fb.draw_text(
            28,
            150,
            &format!(
                "FIRST DOWNS   {:4}  {:4}",
                self.away_stats.first_downs, self.home_stats.first_downs
            ),
            white,
        );
        fb.draw_text(
            28,
            164,
            &format!(
                "TURNOVERS     {:4}  {:4}",
                self.away_stats.turnovers, self.home_stats.turnovers
            ),
            white,
        );

        let winner = if self.away_stats.score > self.home_stats.score {
            format!("{} WINS!", self.away.code)
        } else if self.home_stats.score > self.away_stats.score {
            format!("{} WINS!", self.home.code)
        } else {
            "TIE GAME!".to_owned()
        };
        fb.draw_text_centered(186, &winner, gold);
        fb.draw_text_centered(206, "PRESS A OR START TO CONTINUE", nes_color(0x2A));
    }
}
