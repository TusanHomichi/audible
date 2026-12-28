//! Live carrier/defender movement, tackling, down progression, kicking, and game clock.

use super::{
    ActorRole, FIELD_HEIGHT_PX, FIELD_LEN_YDS, FIELD_TOP_PX, FIELD_WID_YDS, FieldActor,
    LEFT_GOAL_X, MatchPhase, MatchState, PX_PER_YARD_X, PostBannerAction, RIGHT_GOAL_X, TeamSide,
};
use crate::audio::{AudioEvent, MusicTrack, SfxCue};
use crate::pad::Pad;
use crate::ppu::NES_WIDTH;
use crate::rules::{MatchEvent, ScoreKind};

impl MatchState {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn step_carrier_and_defense(
        &mut self,
        offense: TeamSide,
        play_guessed: bool,
        in_pass_coverage: bool,
        p1: Pad,
        p1_pressed: Pad,
        p2: Pad,
        p2_pressed: Pad,
        audio: &mut Vec<AudioEvent>,
        is_kick_return: bool,
    ) {
        let Some(carrier_idx) = self.ball.carrier else {
            return;
        };
        let (off_pad, off_pressed) = self.side_input(offense, p1, p1_pressed, p2, p2_pressed);
        let (def_pad, def_pressed) =
            self.side_input(offense.other(), p1, p1_pressed, p2, p2_pressed);

        // 1. Move carrier (human or CPU)
        let dir = offense.dir();
        let mut boost = 1.0_f32;
        if self.control.is_human(offense) {
            self.user_actor = carrier_idx;
            let (mut ix, iy) = dpad_vec(off_pad);
            // B cycles pass receivers while behind the LOS on a pass play; never dive then.
            if !in_pass_coverage
                && off_pressed.contains(Pad::B)
                && self.actors[carrier_idx].dive_timer == 0
            {
                self.actors[carrier_idx].dive_timer = 14;
                if ix == 0.0 && iy == 0.0 {
                    ix = dir;
                }
            }
            if !in_pass_coverage && off_pad.contains(Pad::A) {
                boost = 1.12;
            }
            let a = &mut self.actors[carrier_idx];
            if a.dive_timer > 0 {
                a.dive_timer -= 1;
                a.vx = dir * a.max_speed * 1.35;
                a.vy *= 0.85;
            } else {
                a.vx = ix * a.max_speed * boost;
                a.vy = iy * a.max_speed * boost;
            }
            a.x = (a.x + a.vx).clamp(0.5, FIELD_LEN_YDS - 0.5);
            a.y = (a.y + a.vy).clamp(0.0, FIELD_WID_YDS);
            if a.vx.abs() > 0.005 {
                a.facing_right = a.vx > 0.0;
                a.anim_tick = a.anim_tick.wrapping_add(1);
            } else if a.vy.abs() > 0.005 {
                a.anim_tick = a.anim_tick.wrapping_add(1);
            }
        } else if in_pass_coverage && carrier_idx == 0 {
            // CPU quarterback drops back in the pocket behind the LOS until throwing.
            let cx = self.actors[0].x;
            let cy = self.actors[0].y;
            let pocket_x = (self.los_x - dir * 5.5).clamp(2.0, FIELD_LEN_YDS - 2.0);
            let mut dodge_y = 0.0_f32;
            for def in &self.actors[11..18] {
                if dist2d(cx, cy, def.x, def.y) < 4.5 {
                    dodge_y += if cy >= def.y { 1.0 } else { -1.0 };
                }
            }
            let target_y = (FIELD_WID_YDS * 0.5 + dodge_y * 4.0).clamp(8.0, FIELD_WID_YDS - 8.0);
            steer_toward(&mut self.actors[0], pocket_x, target_y, 0.72);
            self.actors[0].facing_right = offense == TeamSide::Away;
        } else {
            // CPU carrier runs downfield and jukes nearest defender
            let cx = self.actors[carrier_idx].x;
            let cy = self.actors[carrier_idx].y;
            let mut dodge_y = 0.0_f32;
            for def in &self.actors[11..] {
                let d = dist2d(cx, cy, def.x, def.y);
                if d < 5.0 {
                    dodge_y += if cy >= def.y { 1.0 } else { -1.0 };
                }
            }
            let target_x = if offense == TeamSide::Away {
                RIGHT_GOAL_X + 4.0
            } else {
                LEFT_GOAL_X - 4.0
            };
            let target_y = (cy + dodge_y * 3.5).clamp(4.0, FIELD_WID_YDS - 4.0);
            steer_toward(&mut self.actors[carrier_idx], target_x, target_y, 1.0);
        }

        // 2. Offensive blockers engage nearest defenders
        let carrier_x = self.actors[carrier_idx].x;
        let def_positions: [(f32, f32); 11] =
            core::array::from_fn(|i| (self.actors[11 + i].x, self.actors[11 + i].y));
        for (i, a) in self.actors.iter_mut().enumerate().take(11) {
            if i == carrier_idx {
                continue;
            }
            if matches!(a.role, ActorRole::Ol | ActorRole::Rb2) || is_kick_return {
                // Find nearest defender to block
                let mut near = (carrier_x + dir * 3.0, a.y);
                let mut best_d = f32::MAX;
                for &(dx, dy) in &def_positions {
                    let d = dist2d(a.x, a.y, dx, dy);
                    if d < best_d {
                        best_d = d;
                        near = (dx, dy);
                    }
                }
                steer_toward(a, near.0, near.1, 0.72);
            }
        }

        // 3. Defense pursuit & human defender control
        self.step_defense_pursuit(
            offense,
            play_guessed,
            in_pass_coverage,
            def_pad,
            def_pressed,
            audio,
        );

        // Sync ball to carrier & camera
        let cx = self.actors[carrier_idx].x;
        let cy = self.actors[carrier_idx].y;
        self.ball.x = cx;
        self.ball.y = cy;
        self.track_camera(cx);

        // 4. Touchdown check
        let scored_td = (offense == TeamSide::Away && cx >= RIGHT_GOAL_X)
            || (offense == TeamSide::Home && cx <= LEFT_GOAL_X);
        if scored_td {
            let yards = ((cx - self.los_x) * dir).round() as i32;
            if !is_kick_return {
                self.record_yardage(offense, yards);
            }
            let td_pts = self.rules.score_points(ScoreKind::Touchdown);
            self.add_points(offense, ScoreKind::Touchdown, td_pts);
            if !is_kick_return {
                self.events.push(MatchEvent::PlayEnd {
                    offense,
                    gain: yards,
                    first_down: true,
                    turnover: false,
                    incomplete: false,
                    sack: false,
                });
            }
            audio.push(AudioEvent::PlaySfx(SfxCue::CrowdCheer));
            audio.push(AudioEvent::PlayMusic(MusicTrack::Touchdown));
            let scorer = self
                .team(offense)
                .player(self.actors[carrier_idx].roster_slot)
                .short_label();
            self.enter_banner(
                "TOUCHDOWN!",
                &format!("{} {}", self.team(offense).code, scorer),
                120,
                PostBannerAction::ExtraPoint { offense },
                audio,
            );
            return;
        }

        // 5. Out-of-bounds check
        if cy <= 0.8 || cy >= FIELD_WID_YDS - 0.8 {
            audio.push(AudioEvent::PlaySfx(SfxCue::Whistle));
            if is_kick_return {
                self.possession = offense;
                self.down = 1;
                self.los_x = cx.clamp(LEFT_GOAL_X + 1.0, RIGHT_GOAL_X - 1.0);
                self.first_down_x = (self.los_x + dir * 10.0).clamp(LEFT_GOAL_X, RIGHT_GOAL_X);
                self.enter_banner(
                    "OUT OF BOUNDS",
                    &self.spot_summary(offense),
                    70,
                    PostBannerAction::PlayCall,
                    audio,
                );
            } else {
                self.finish_down(offense, cx, true, false, false, audio);
            }
            return;
        }

        // 6. Tackle collisions (with stiff-arm / break-tackle check!)
        let carrier_pow = self.actors[carrier_idx].power;
        let carrier_ctrl = self.actors[carrier_idx].skill;
        for def_i in 11..22usize {
            if self.actors[def_i].stun_timer > 0 {
                continue;
            }
            let d = dist2d(cx, cy, self.actors[def_i].x, self.actors[def_i].y);
            let tackle_radius = if self.actors[def_i].dive_timer > 0 {
                2.0
            } else {
                1.45
            };
            if d <= tackle_radius {
                let def_hit = self.actors[def_i].hit_power;
                let stiff_arm = self.control.is_human(offense) && off_pressed.contains(Pad::A);
                let break_chance = self
                    .rules
                    .break_tackle_chance(carrier_pow, def_hit, stiff_arm);
                let roll = (next_rng(&mut self.rng) % 100) as u8;
                if roll < break_chance {
                    // Broken tackle! Stun defender briefly.
                    self.actors[def_i].stun_timer = 32;
                    audio.push(AudioEvent::PlaySfx(SfxCue::BreakTackle));
                    continue;
                }
                audio.push(AudioEvent::PlaySfx(SfxCue::Tackle));
                audio.push(AudioEvent::PlaySfx(SfxCue::Whistle));

                // Rare fumble check
                let fumble_roll = (next_rng(&mut self.rng) % 100) as u8;
                let fumble_threshold = self.rules.fumble_chance(def_hit, carrier_ctrl);
                if !is_kick_return && fumble_roll < fumble_threshold {
                    self.stats_mut(offense).turnovers += 1;
                    let gain = ((cx - self.los_x) * dir).round() as i32;
                    let new_off = offense.other();
                    self.possession = new_off;
                    self.down = 1;
                    self.los_x = cx.clamp(LEFT_GOAL_X + 2.0, RIGHT_GOAL_X - 2.0);
                    self.first_down_x =
                        (self.los_x + new_off.dir() * 10.0).clamp(LEFT_GOAL_X, RIGHT_GOAL_X);
                    self.events.push(MatchEvent::PlayEnd {
                        offense,
                        gain,
                        first_down: false,
                        turnover: true,
                        incomplete: false,
                        sack: false,
                    });
                    audio.push(AudioEvent::PlayMusic(MusicTrack::Turnover));
                    self.enter_banner(
                        "FUMBLE!",
                        &format!("{} RECOVERS", self.team(new_off).code),
                        95,
                        PostBannerAction::PlayCall,
                        audio,
                    );
                    return;
                }

                if is_kick_return {
                    self.possession = offense;
                    self.down = 1;
                    self.los_x = cx.clamp(LEFT_GOAL_X + 1.0, RIGHT_GOAL_X - 1.0);
                    self.first_down_x = (self.los_x + dir * 10.0).clamp(LEFT_GOAL_X, RIGHT_GOAL_X);
                    self.enter_banner(
                        "RETURN TACKLED",
                        &self.spot_summary(offense),
                        70,
                        PostBannerAction::PlayCall,
                        audio,
                    );
                } else {
                    let is_sack = in_pass_coverage && carrier_idx == 0;
                    if is_sack {
                        audio.push(AudioEvent::PlaySfx(SfxCue::CrowdCheer));
                    }
                    self.finish_down(offense, cx, false, false, is_sack, audio);
                }
                return;
            }
        }
    }

    pub(super) fn step_defense_pursuit(
        &mut self,
        offense: TeamSide,
        play_guessed: bool,
        in_pass_coverage: bool,
        pad: Pad,
        pressed: Pad,
        audio: &mut Vec<AudioEvent>,
    ) {
        let defense = offense.other();
        let target_x = self.ball.x;
        let target_y = self.ball.y;

        if self.control.is_human(defense) {
            if !(11..22).contains(&self.defense_user_actor) {
                self.defense_user_actor = self.closest_defender_to(target_x, target_y);
            }
            if pressed.contains(Pad::B) {
                self.defense_user_actor = self.closest_defender_to(target_x, target_y);
                audio.push(AudioEvent::PlaySfx(SfxCue::CursorMove));
            }
            let (ix, iy) = dpad_vec(pad);
            let idx = self.defense_user_actor;
            let a = &mut self.actors[idx];
            if a.stun_timer > 0 {
                a.stun_timer -= 1;
            } else {
                if pressed.contains(Pad::A) && a.dive_timer == 0 {
                    a.dive_timer = 14;
                }
                let mult = if a.dive_timer > 0 {
                    a.dive_timer -= 1;
                    1.35
                } else {
                    1.05
                };
                a.vx = ix * a.max_speed * mult;
                a.vy = iy * a.max_speed * mult;
                a.x = (a.x + a.vx).clamp(0.5, FIELD_LEN_YDS - 0.5);
                a.y = (a.y + a.vy).clamp(0.5, FIELD_WID_YDS - 0.5);
                if a.vx.abs() > 0.005 {
                    a.facing_right = a.vx > 0.0;
                    a.anim_tick = a.anim_tick.wrapping_add(1);
                }
            }
        }

        let speed_scale = if play_guessed { 1.04 } else { 0.86 };
        let dir = offense.dir();
        let off_positions: [(f32, f32); 11] =
            core::array::from_fn(|i| (self.actors[i].x, self.actors[i].y));

        for idx in 11..22usize {
            if self.control.is_human(defense) && idx == self.defense_user_actor {
                continue;
            }
            let a = &mut self.actors[idx];
            if a.stun_timer > 0 {
                a.stun_timer -= 1;
                continue;
            }
            // Authentic pass coverage: DBs mirror receivers and LBs drop into zones
            // until the ball is thrown or the QB scrambles past the line of scrimmage.
            if in_pass_coverage && idx >= 18 {
                let (cov_x, cov_y) = match idx {
                    18 => (off_positions[3].0 + dir * 2.5, off_positions[3].1),
                    19 => (off_positions[4].0 + dir * 2.5, off_positions[4].1),
                    20 => (
                        (off_positions[5].0 + dir * 5.0).clamp(LEFT_GOAL_X, RIGHT_GOAL_X),
                        (off_positions[5].1 * 0.6 + FIELD_WID_YDS * 0.2),
                    ),
                    _ => (
                        (off_positions[1].0 + dir * 6.0).clamp(LEFT_GOAL_X, RIGHT_GOAL_X),
                        (off_positions[1].1 * 0.5 + FIELD_WID_YDS * 0.25),
                    ),
                };
                steer_toward(a, cov_x, cov_y, 0.90);
                continue;
            }
            if in_pass_coverage && !play_guessed && (14..18).contains(&idx) {
                let lane_y = 8.0 + ((idx - 14) as f32) * 12.0;
                let zone_x = (self.los_x + dir * 6.5).clamp(LEFT_GOAL_X + 2.0, RIGHT_GOAL_X - 2.0);
                steer_toward(a, zone_x, lane_y, 0.72);
                continue;
            }
            // Check blocker slowing for DL/LB near OL
            let mut blocked = false;
            if matches!(a.role, ActorRole::Dl | ActorRole::Lb) && !play_guessed {
                for &(bx, by) in &off_positions[6..11] {
                    if dist2d(a.x, a.y, bx, by) < 1.8 {
                        blocked = true;
                        break;
                    }
                }
            }
            let eff = if blocked {
                speed_scale * 0.35
            } else {
                speed_scale
            };
            steer_toward(a, target_x, target_y, eff);
        }
    }

    fn closest_defender_to(&self, x: f32, y: f32) -> usize {
        let mut best = 11usize;
        let mut best_d = f32::MAX;
        for (i, a) in self.actors[11..].iter().enumerate() {
            let d = dist2d(a.x, a.y, x, y);
            if d < best_d {
                best_d = d;
                best = 11 + i;
            }
        }
        best
    }

    pub(super) fn finish_down(
        &mut self,
        offense: TeamSide,
        spot_x: f32,
        out_of_bounds: bool,
        incomplete: bool,
        is_sack: bool,
        audio: &mut Vec<AudioEvent>,
    ) {
        let dir = offense.dir();
        // Safety check
        let is_safety = !incomplete
            && ((offense == TeamSide::Away && spot_x <= LEFT_GOAL_X)
                || (offense == TeamSide::Home && spot_x >= RIGHT_GOAL_X));
        if is_safety {
            let defense = offense.other();
            let safety_pts = self.rules.score_points(ScoreKind::Safety);
            self.add_points(defense, ScoreKind::Safety, safety_pts);
            let gain = ((spot_x - self.los_x) * dir).round() as i32;
            self.events.push(MatchEvent::PlayEnd {
                offense,
                gain,
                first_down: false,
                turnover: true,
                incomplete: false,
                sack: is_sack,
            });
            audio.push(AudioEvent::PlaySfx(SfxCue::CrowdCheer));
            self.enter_banner(
                &format!("SAFETY! +{safety_pts} PTS"),
                &format!("{} DEFENSE SCORES", self.team(defense).code),
                100,
                PostBannerAction::Kickoff {
                    kicking_side: offense,
                },
                audio,
            );
            return;
        }

        let new_los = spot_x.clamp(LEFT_GOAL_X + 1.0, RIGHT_GOAL_X - 1.0);
        let gain = if incomplete {
            0
        } else {
            ((new_los - self.los_x) * dir).round() as i32
        };
        if !incomplete {
            self.record_yardage(offense, gain);
            self.los_x = new_los;
        }

        let got_first = !incomplete
            && ((offense == TeamSide::Away && self.los_x >= self.first_down_x)
                || (offense == TeamSide::Home && self.los_x <= self.first_down_x));

        let (title, detail) = if incomplete {
            self.down += 1;
            ("INCOMPLETE PASS".to_owned(), self.down_text(offense))
        } else if got_first {
            self.down = 1;
            self.first_down_x = (self.los_x + dir * 10.0).clamp(LEFT_GOAL_X, RIGHT_GOAL_X);
            self.stats_mut(offense).first_downs += 1;
            audio.push(AudioEvent::PlaySfx(SfxCue::FirstDown));
            ("FIRST DOWN!".to_owned(), format!("GAIN OF {gain} YDS"))
        } else {
            self.down += 1;
            let headline = if is_sack {
                format!("SACK! LOSS OF {} YDS", (-gain).max(0))
            } else if gain < 0 {
                format!("LOSS OF {} YDS", -gain)
            } else if out_of_bounds {
                format!("OUT OF BOUNDS +{gain}")
            } else {
                format!("GAIN OF {gain} YDS")
            };
            (headline, self.down_text(offense))
        };

        if self.down > 4 {
            let new_off = offense.other();
            self.possession = new_off;
            self.down = 1;
            self.first_down_x =
                (self.los_x + new_off.dir() * 10.0).clamp(LEFT_GOAL_X, RIGHT_GOAL_X);
            self.events.push(MatchEvent::PlayEnd {
                offense,
                gain,
                first_down: false,
                turnover: true,
                incomplete,
                sack: is_sack,
            });
            audio.push(AudioEvent::PlayMusic(MusicTrack::Turnover));
            self.enter_banner(
                "TURNOVER ON DOWNS",
                &format!("{} TAKES OVER", self.team(new_off).code),
                90,
                PostBannerAction::PlayCall,
                audio,
            );
            return;
        }

        self.events.push(MatchEvent::PlayEnd {
            offense,
            gain,
            first_down: got_first,
            turnover: false,
            incomplete,
            sack: is_sack,
        });
        self.enter_banner(&title, &detail, 70, PostBannerAction::PlayCall, audio);
    }

    pub(super) fn launch_special_kick(
        &mut self,
        offense: TeamSide,
        is_fg: bool,
        is_pat: bool,
        meter: u8,
        audio: &mut Vec<AudioEvent>,
    ) {
        let dir = offense.dir();
        let kicker = self.team(offense).player(if is_fg { 28 } else { 29 });
        let dist_to_goal = match offense {
            TeamSide::Away => RIGHT_GOAL_X - self.los_x,
            TeamSide::Home => self.los_x - LEFT_GOAL_X,
        };
        let accuracy_err = (i32::from(meter) - 50).abs();
        let max_range = self.rules.field_goal_max_range(kicker.kicking_ability);
        let good = if is_pat {
            accuracy_err <= 36
        } else if is_fg {
            dist_to_goal + 17.0 <= max_range + 15.0 && accuracy_err <= 26
        } else {
            true
        };
        let travel = if is_fg {
            dist_to_goal + 12.0
        } else {
            (28.0
                + f32::from(kicker.kicking_ability) * 0.28
                + (50 - accuracy_err).max(0) as f32 * 0.2)
                .clamp(25.0, 58.0)
        };
        let frames = 58.0_f32;
        self.ball.x = self.los_x;
        self.ball.y = FIELD_WID_YDS * 0.5;
        self.ball.z = 0.5;
        self.ball.vx = (dir * travel) / frames;
        self.ball.vy = if good { 0.0 } else { 0.14 };
        self.ball.vz = 1.35;
        self.ball.carrier = None;
        self.ball.in_flight = true;
        self.ball.is_kick = true;
        audio.push(AudioEvent::PlaySfx(SfxCue::Kick));
        self.phase = MatchPhase::KickFlight {
            offense,
            is_fg,
            is_pat,
            good,
            timer: frames as u16,
        };
    }

    pub(super) fn resolve_special_kick(
        &mut self,
        offense: TeamSide,
        is_fg: bool,
        is_pat: bool,
        good: bool,
        audio: &mut Vec<AudioEvent>,
    ) {
        self.ball.in_flight = false;
        if is_pat {
            if good {
                let pat_pts = self.rules.score_points(ScoreKind::ExtraPoint);
                self.add_points(offense, ScoreKind::ExtraPoint, pat_pts);
                audio.push(AudioEvent::PlaySfx(SfxCue::CrowdCheer));
                self.enter_banner(
                    "EXTRA POINT GOOD!",
                    &format!("{} +{pat_pts} PT", self.team(offense).code),
                    80,
                    PostBannerAction::Kickoff {
                        kicking_side: offense,
                    },
                    audio,
                );
            } else {
                audio.push(AudioEvent::PlaySfx(SfxCue::Cancel));
                self.enter_banner(
                    "EXTRA POINT WIDE",
                    "NO GOOD",
                    80,
                    PostBannerAction::Kickoff {
                        kicking_side: offense,
                    },
                    audio,
                );
            }
            return;
        }
        if is_fg {
            if good {
                let fg_pts = self.rules.score_points(ScoreKind::FieldGoal);
                self.add_points(offense, ScoreKind::FieldGoal, fg_pts);
                audio.push(AudioEvent::PlaySfx(SfxCue::CrowdCheer));
                audio.push(AudioEvent::PlayMusic(MusicTrack::Touchdown));
                self.enter_banner(
                    "FIELD GOAL GOOD!",
                    &format!("{} +{fg_pts} PTS", self.team(offense).code),
                    90,
                    PostBannerAction::Kickoff {
                        kicking_side: offense,
                    },
                    audio,
                );
            } else {
                let new_off = offense.other();
                self.possession = new_off;
                self.down = 1;
                self.first_down_x =
                    (self.los_x + new_off.dir() * 10.0).clamp(LEFT_GOAL_X, RIGHT_GOAL_X);
                audio.push(AudioEvent::PlaySfx(SfxCue::Cancel));
                self.enter_banner(
                    "FIELD GOAL NO GOOD",
                    &format!("{} TAKES OVER", self.team(new_off).code),
                    85,
                    PostBannerAction::PlayCall,
                    audio,
                );
            }
            return;
        }
        // Punt
        let new_off = offense.other();
        self.possession = new_off;
        self.down = 1;
        let landed = self.ball.x;
        let touchback = (new_off == TeamSide::Away && landed <= LEFT_GOAL_X)
            || (new_off == TeamSide::Home && landed >= RIGHT_GOAL_X);
        self.los_x = if touchback {
            if new_off == TeamSide::Away {
                LEFT_GOAL_X + 20.0
            } else {
                RIGHT_GOAL_X - 20.0
            }
        } else {
            landed.clamp(LEFT_GOAL_X + 2.0, RIGHT_GOAL_X - 2.0)
        };
        self.first_down_x = (self.los_x + new_off.dir() * 10.0).clamp(LEFT_GOAL_X, RIGHT_GOAL_X);
        audio.push(AudioEvent::PlaySfx(SfxCue::Whistle));
        self.enter_banner(
            if touchback {
                "PUNT TOUCHBACK"
            } else {
                "PUNT DOWNED"
            },
            &self.spot_summary(new_off),
            80,
            PostBannerAction::PlayCall,
            audio,
        );
    }

    pub(super) fn advance_game_clock(&mut self, audio: &mut Vec<AudioEvent>) {
        self.clock_subticks = self.clock_subticks.saturating_add(1);
        if self.clock_subticks < self.clock_rate.max(1) {
            return;
        }
        self.clock_subticks = 0;
        if self.clock_seconds > 0 {
            self.clock_seconds -= 1;
        }
        if self.clock_seconds == 0 {
            audio.push(AudioEvent::PlaySfx(SfxCue::QuarterEnd));
        }
    }

    fn check_quarter_rollover(
        &mut self,
        after_rollover: PostBannerAction,
        audio: &mut Vec<AudioEvent>,
    ) -> bool {
        if self.clock_seconds > 0 {
            return false;
        }
        if self.quarter == 2 {
            self.quarter = 3;
            self.clock_seconds = self.quarter_duration;
            let second_half_kicker = self.first_half_kicker.other();
            audio.push(AudioEvent::PlayMusic(MusicTrack::Halftime));
            self.enter_banner(
                "HALFTIME",
                &format!(
                    "{} {} - {} {}",
                    self.away.code, self.away_stats.score, self.home.code, self.home_stats.score
                ),
                130,
                PostBannerAction::HalftimeThenKickoff {
                    kicking_side: second_half_kicker,
                },
                audio,
            );
            return true;
        }
        if self.quarter >= 4 && self.away_stats.score != self.home_stats.score {
            audio.push(AudioEvent::PlayMusic(MusicTrack::PostGame));
            self.enter_banner(
                "FINAL WHISTLE!",
                &format!(
                    "{} {} - {} {}",
                    self.away.code, self.away_stats.score, self.home.code, self.home_stats.score
                ),
                120,
                PostBannerAction::FinalScore,
                audio,
            );
            return true;
        }
        if self.quarter < 5 {
            self.quarter += 1;
            self.clock_seconds = self.quarter_duration;
            let (label, next_action) = if self.quarter == 5 {
                (
                    "OVERTIME!",
                    PostBannerAction::Kickoff {
                        kicking_side: self.first_half_kicker,
                    },
                )
            } else {
                ("END OF QUARTER", after_rollover)
            };
            self.enter_banner(
                label,
                &format!("STARTING Q{}", self.quarter.min(4)),
                80,
                next_action,
                audio,
            );
            return true;
        }
        audio.push(AudioEvent::PlayMusic(MusicTrack::PostGame));
        self.phase = MatchPhase::FinalScore;
        true
    }

    pub(super) fn finish_banner(&mut self, next: PostBannerAction, audio: &mut Vec<AudioEvent>) {
        match next {
            PostBannerAction::PlayCall => {
                if !self.check_quarter_rollover(PostBannerAction::PlayCall, audio) {
                    self.enter_play_call(self.possession, audio);
                }
            }
            PostBannerAction::Kickoff { kicking_side } => {
                if !self.check_quarter_rollover(PostBannerAction::Kickoff { kicking_side }, audio) {
                    self.start_kickoff_meter(kicking_side, audio);
                }
            }
            PostBannerAction::ExtraPoint { offense } => {
                self.los_x = if offense == TeamSide::Away {
                    RIGHT_GOAL_X - 3.0
                } else {
                    LEFT_GOAL_X + 3.0
                };
                self.spawn_scrimmage_formation(offense, 0);
                self.phase = MatchPhase::KickMeter {
                    offense,
                    is_fg: true,
                    is_pat: true,
                    meter: 20,
                    rising: true,
                    cpu_timer: 20,
                };
            }
            PostBannerAction::HalftimeThenKickoff { kicking_side } => {
                self.start_kickoff_meter(kicking_side, audio);
            }
            PostBannerAction::FinalScore => {
                self.phase = MatchPhase::FinalScore;
            }
        }
    }

    pub(super) fn enter_banner(
        &mut self,
        title: &str,
        detail: &str,
        timer: u16,
        next: PostBannerAction,
        _audio: &mut Vec<AudioEvent>,
    ) {
        self.phase = MatchPhase::Banner {
            title: title.to_owned(),
            detail: detail.to_owned(),
            timer,
            next,
        };
    }

    fn add_points(&mut self, side: TeamSide, kind: ScoreKind, pts: u16) {
        let q = usize::from(self.quarter.saturating_sub(1)).min(4);
        let stats = self.stats_mut(side);
        stats.score = stats.score.saturating_add(pts);
        stats.quarter_points[q] = stats.quarter_points[q].saturating_add(pts);
        self.events.push(MatchEvent::Score {
            side,
            kind,
            points: pts,
            away_score: self.away_stats.score,
            home_score: self.home_stats.score,
        });
    }

    fn record_yardage(&mut self, side: TeamSide, yards: i32) {
        let is_pass = matches!(self.phase, MatchPhase::LivePlay { is_pass: true, .. });
        let stats = self.stats_mut(side);
        if is_pass {
            stats.pass_yards += yards;
        } else {
            stats.rush_yards += yards;
        }
    }

    pub(super) fn track_camera(&mut self, focus_x: f32) {
        let vis_yds = (NES_WIDTH as f32) / PX_PER_YARD_X;
        let desired = focus_x - vis_yds * 0.5;
        self.camera_x = desired.clamp(0.0, (FIELD_LEN_YDS - vis_yds).max(0.0));
    }

    pub(super) fn yard_to_px_x(&self, yard_x: f32) -> i32 {
        ((yard_x - self.camera_x) * PX_PER_YARD_X).round() as i32
    }

    pub(super) fn yard_to_px_y(yard_y: f32) -> i32 {
        FIELD_TOP_PX + ((yard_y / FIELD_WID_YDS) * (FIELD_HEIGHT_PX as f32)).round() as i32
    }

    pub(super) fn down_text(&self, offense: TeamSide) -> String {
        let ordinal = match self.down {
            1 => "1ST",
            2 => "2ND",
            3 => "3RD",
            _ => "4TH",
        };
        let to_go = ((self.first_down_x - self.los_x) * offense.dir())
            .round()
            .max(1.0) as i32;
        format!("{ordinal} & {to_go}")
    }

    pub(super) fn spot_summary(&self, offense: TeamSide) -> String {
        let yd = ((self.los_x - LEFT_GOAL_X).round() as i32).clamp(1, 99);
        let side_yd = if yd <= 50 { yd } else { 100 - yd };
        format!("{} BALL AT {}", self.team(offense).code, side_yd)
    }
}

pub(super) fn dpad_vec(pad: Pad) -> (f32, f32) {
    let mut x = 0.0_f32;
    let mut y = 0.0_f32;
    if pad.contains(Pad::LEFT) {
        x -= 1.0;
    }
    if pad.contains(Pad::RIGHT) {
        x += 1.0;
    }
    if pad.contains(Pad::UP) {
        y -= 1.0;
    }
    if pad.contains(Pad::DOWN) {
        y += 1.0;
    }
    if x != 0.0 && y != 0.0 {
        x *= 0.707_106_77;
        y *= 0.707_106_77;
    }
    (x, y)
}

pub(super) fn steer_toward(a: &mut FieldActor, tx: f32, ty: f32, mult: f32) {
    let dx = tx - a.x;
    let dy = ty - a.y;
    let d = (dx * dx + dy * dy).sqrt();
    if d > 0.15 {
        let sp = a.max_speed * mult;
        a.vx = (dx / d) * sp;
        a.vy = (dy / d) * sp;
        a.x = (a.x + a.vx).clamp(0.5, FIELD_LEN_YDS - 0.5);
        a.y = (a.y + a.vy).clamp(0.5, FIELD_WID_YDS - 0.5);
        a.facing_right = a.vx >= 0.0;
        a.anim_tick = a.anim_tick.wrapping_add(1);
    }
}

pub(super) fn dist2d(ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let dx = ax - bx;
    let dy = ay - by;
    (dx * dx + dy * dy).sqrt()
}

pub(super) fn next_rng(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
