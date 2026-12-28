//! Kickoff, scrimmage formations, play calling, pass routes, and snap logic.

use super::physics::{dist2d, next_rng, steer_toward};
use super::{
    ActorRole, BallState, FIELD_LEN_YDS, FIELD_WID_YDS, FieldActor, LEFT_GOAL_X, MatchPhase,
    MatchState, PostBannerAction, RIGHT_GOAL_X, TeamSide,
};
use crate::audio::{AudioEvent, MusicTrack, SfxCue};
use crate::pad::Pad;
use crate::rules::{CpuPlayChoice, MatchEvent};

impl MatchState {
    pub(super) fn start_kickoff_meter(
        &mut self,
        kicking_side: TeamSide,
        audio: &mut Vec<AudioEvent>,
    ) {
        self.spawn_kickoff_formation(kicking_side);
        audio.push(AudioEvent::PlaySfx(SfxCue::Whistle));
        audio.push(AudioEvent::PlayMusic(MusicTrack::OnField));
        let cpu_timer = 20 + (next_rng(&mut self.rng) % 25) as u8;
        self.phase = MatchPhase::KickoffMeter {
            kicking_side,
            meter: 20,
            rising: true,
            cpu_timer,
        };
    }

    pub(super) fn spawn_kickoff_formation(&mut self, kicking_side: TeamSide) {
        self.actors.clear();
        let recv_side = kicking_side.other();
        let kick_x = match kicking_side {
            TeamSide::Away => LEFT_GOAL_X + 35.0,
            TeamSide::Home => RIGHT_GOAL_X - 35.0,
        };
        let recv_x = match recv_side {
            TeamSide::Away => LEFT_GOAL_X + 8.0,
            TeamSide::Home => RIGHT_GOAL_X - 8.0,
        };
        // 11 return team actors (`0..11`, index 0 = deep returner)
        let recv_team = self.team(recv_side).clone();
        let ret_slot = usize::from(recv_team.kick_returner).min(recv_team.roster.len() - 1);
        for i in 0..11usize {
            let slot = if i == 0 { ret_slot } else { (i + 2) % 28 };
            let p = recv_team.player(slot);
            let (ax, ay) = if i == 0 {
                (recv_x, FIELD_WID_YDS * 0.5)
            } else {
                let row = if i <= 5 { 14.0 } else { 28.0 };
                let x = recv_x + recv_side.dir() * row;
                let y = 7.0 + ((i - 1) % 5) as f32 * 9.5;
                (x, y)
            };
            self.actors.push(FieldActor {
                side: recv_side,
                roster_slot: slot,
                role: if i == 0 {
                    ActorRole::Rb1
                } else {
                    ActorRole::Ol
                },
                x: ax,
                y: ay,
                vx: 0.0,
                vy: 0.0,
                max_speed: self.rules.rating_to_speed(p.max_speed),
                power: p.rushing_power,
                hit_power: p.hitting_power,
                skill: p.ball_control,
                facing_right: recv_side == TeamSide::Away,
                anim_tick: 0,
                dive_timer: 0,
                stun_timer: 0,
                route_kind: 0,
            });
        }
        // 11 kickoff coverage actors (`11..22`)
        let kick_team = self.team(kicking_side).clone();
        for i in 0..11usize {
            let slot = if i == 0 { 28 } else { (17 + i) % 28 };
            let p = kick_team.player(slot);
            let y = if i == 0 {
                FIELD_WID_YDS * 0.5
            } else {
                4.0 + (i as f32) * 4.4
            };
            self.actors.push(FieldActor {
                side: kicking_side,
                roster_slot: slot,
                role: ActorRole::Db,
                x: kick_x,
                y,
                vx: 0.0,
                vy: 0.0,
                max_speed: self.rules.rating_to_speed(p.max_speed) * 0.96,
                power: p.rushing_power,
                hit_power: p.hitting_power,
                skill: p.quickness,
                facing_right: kicking_side == TeamSide::Away,
                anim_tick: 0,
                dive_timer: 0,
                stun_timer: 0,
                route_kind: 0,
            });
        }
        self.ball = BallState {
            x: kick_x,
            y: FIELD_WID_YDS * 0.5,
            z: 0.0,
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            carrier: None,
            in_flight: false,
            target_actor: Some(0),
            is_kick: true,
        };
        self.user_actor = 0;
        self.defense_user_actor = 11;
        self.track_camera(kick_x);
    }

    pub(super) fn launch_kickoff(
        &mut self,
        kicking_side: TeamSide,
        meter: u8,
        audio: &mut Vec<AudioEvent>,
    ) {
        let recv_side = kicking_side.other();
        let kicker = self.team(kicking_side).player(28);
        let power_factor =
            0.72 + (f32::from(meter) / 100.0) * 0.35 + (f32::from(kicker.kicking_ability) / 400.0);
        let distance = (42.0 * power_factor).clamp(36.0, 62.0);
        let flight_ticks = 68.0_f32;
        self.ball.vx = (kicking_side.dir() * distance) / flight_ticks;
        self.ball.vy = ((next_rng(&mut self.rng) % 11) as f32 - 5.0) * 0.02;
        self.ball.vz = 1.45;
        self.ball.z = 0.4;
        self.ball.in_flight = true;
        self.ball.carrier = None;
        self.ball.is_kick = true;
        audio.push(AudioEvent::PlaySfx(SfxCue::Kick));
        self.phase = MatchPhase::KickoffReturn {
            offense: recv_side,
            ticks: 0,
        };
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn step_kickoff_return(
        &mut self,
        offense: TeamSide,
        ticks: u16,
        p1: Pad,
        p1_pressed: Pad,
        p2: Pad,
        p2_pressed: Pad,
        audio: &mut Vec<AudioEvent>,
    ) {
        if self.ball.in_flight {
            self.ball.x = (self.ball.x + self.ball.vx).clamp(1.0, FIELD_LEN_YDS - 1.0);
            self.ball.y = (self.ball.y + self.ball.vy).clamp(2.0, FIELD_WID_YDS - 2.0);
            self.ball.z += self.ball.vz;
            self.ball.vz -= 0.043;
            // Move returner toward landing ball
            if let Some(ret) = self.actors.first_mut() {
                steer_toward(ret, self.ball.x, self.ball.y, 0.85);
            }
            // Coverage runs downfield
            for def in &mut self.actors[11..] {
                steer_toward(def, self.ball.x, def.y, 0.90);
            }
            self.track_camera(self.ball.x);
            if self.ball.z <= 0.0 {
                self.ball.z = 0.0;
                self.ball.in_flight = false;
                let touchback = (offense == TeamSide::Away && self.ball.x < LEFT_GOAL_X)
                    || (offense == TeamSide::Home && self.ball.x > RIGHT_GOAL_X);
                if touchback {
                    self.possession = offense;
                    self.down = 1;
                    self.los_x = if offense == TeamSide::Away {
                        LEFT_GOAL_X + 20.0
                    } else {
                        RIGHT_GOAL_X - 20.0
                    };
                    self.first_down_x =
                        (self.los_x + offense.dir() * 10.0).clamp(LEFT_GOAL_X, RIGHT_GOAL_X);
                    self.enter_banner(
                        "TOUCHBACK",
                        "1ST & 10 AT THE 20",
                        75,
                        PostBannerAction::PlayCall,
                        audio,
                    );
                    return;
                }
                if let Some(ret) = self.actors.first_mut() {
                    ret.x = self.ball.x;
                    ret.y = self.ball.y;
                }
                self.ball.carrier = Some(0);
                self.ball.is_kick = false;
                audio.push(AudioEvent::PlaySfx(SfxCue::Catch));
            }
            self.phase = MatchPhase::KickoffReturn {
                offense,
                ticks: ticks + 1,
            };
            return;
        }

        // Live kick return!
        self.advance_game_clock(audio);
        self.step_carrier_and_defense(
            offense, false, false, p1, p1_pressed, p2, p2_pressed, audio, true,
        );
        if matches!(self.phase, MatchPhase::KickoffReturn { .. }) {
            self.phase = MatchPhase::KickoffReturn {
                offense,
                ticks: ticks + 1,
            };
        }
    }

    pub(super) fn enter_play_call(&mut self, offense: TeamSide, audio: &mut Vec<AudioEvent>) {
        self.possession = offense;
        let def_call = (next_rng(&mut self.rng) % 8) as u8;
        let cpu_timer = if self.control.calls_plays(offense.other()) {
            120
        } else {
            42
        };
        audio.push(AudioEvent::PlayMusic(MusicTrack::PlayCall));
        self.phase = MatchPhase::PlayCall {
            offense,
            cursor: 0,
            cpu_timer,
            defense_call: def_call,
            offense_ready: false,
            defense_ready: false,
        };
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn step_play_call(
        &mut self,
        offense: TeamSide,
        mut cursor: u8,
        mut cpu_timer: u8,
        mut defense_call: u8,
        mut offense_ready: bool,
        mut defense_ready: bool,
        p1: Pad,
        p1_pressed: Pad,
        p2: Pad,
        p2_pressed: Pad,
        audio: &mut Vec<AudioEvent>,
    ) {
        let defense = offense.other();
        let off_human = self.control.calls_plays(offense);
        let def_human = self.control.calls_plays(defense);

        let direct_slot = |pad: Pad, pressed: Pad| -> Option<u8> {
            let dir = if pad.contains(Pad::LEFT) {
                Some(0u8)
            } else if pad.contains(Pad::UP) {
                Some(1u8)
            } else if pad.contains(Pad::RIGHT) {
                Some(2u8)
            } else if pad.contains(Pad::DOWN) {
                Some(3u8)
            } else {
                None
            };
            let col = dir?;
            if pressed.intersects(Pad::A | Pad::B) {
                Some(if pressed.contains(Pad::B) {
                    4 + col
                } else {
                    col
                })
            } else {
                None
            }
        };

        // 1. Offensive play selection (human/coach via side pad, or CPU)
        if off_human {
            if !offense_ready {
                let (off_pad, off_pressed) =
                    self.side_input(offense, p1, p1_pressed, p2, p2_pressed);
                if let Some(chosen) = direct_slot(off_pad, off_pressed) {
                    cursor = chosen;
                    offense_ready = true;
                    audio.push(AudioEvent::PlaySfx(SfxCue::Confirm));
                } else {
                    if off_pressed.contains(Pad::SELECT) {
                        cursor = if cursor == 8 { 9 } else { 8 };
                        audio.push(AudioEvent::PlaySfx(SfxCue::CursorMove));
                    }
                    let prev = cursor;
                    if off_pressed.contains(Pad::LEFT) {
                        cursor = match cursor {
                            0..=3 => (cursor + 3) % 4,
                            4..=7 => 4 + (cursor - 4 + 3) % 4,
                            8 => 9,
                            _ => 8,
                        };
                    } else if off_pressed.contains(Pad::RIGHT) {
                        cursor = match cursor {
                            0..=3 => (cursor + 1) % 4,
                            4..=7 => 4 + (cursor - 4 + 1) % 4,
                            8 => 9,
                            _ => 8,
                        };
                    } else if off_pressed.contains(Pad::UP) {
                        cursor = match cursor {
                            0..=3 => 8 + (cursor / 2).min(1),
                            4..=7 => cursor - 4,
                            8 => 4,
                            _ => 6,
                        };
                    } else if off_pressed.contains(Pad::DOWN) {
                        cursor = match cursor {
                            0..=3 => cursor + 4,
                            4..=7 => 8 + ((cursor - 4) / 2).min(1),
                            8 => 0,
                            _ => 2,
                        };
                    }
                    if cursor != prev {
                        audio.push(AudioEvent::PlaySfx(SfxCue::CursorMove));
                    }
                    if off_pressed.contains(Pad::A) {
                        offense_ready = true;
                        audio.push(AudioEvent::PlaySfx(SfxCue::Confirm));
                    }
                }
            }
        } else if !offense_ready && (cpu_timer == 0 || defense_ready) {
            cursor = self.choose_cpu_offense_slot(offense);
            offense_ready = true;
            audio.push(AudioEvent::PlaySfx(SfxCue::Confirm));
        }

        // 2. Defensive play selection (human/coach via side pad, or CPU)
        if def_human {
            if !defense_ready {
                let (def_pad, def_pressed) =
                    self.side_input(defense, p1, p1_pressed, p2, p2_pressed);
                if let Some(chosen) = direct_slot(def_pad, def_pressed) {
                    defense_call = chosen;
                    defense_ready = true;
                    audio.push(AudioEvent::PlaySfx(SfxCue::Confirm));
                } else {
                    let prev = defense_call;
                    if def_pressed.contains(Pad::LEFT) {
                        defense_call = (defense_call + 7) % 8;
                    } else if def_pressed.contains(Pad::RIGHT) {
                        defense_call = (defense_call + 1) % 8;
                    } else if def_pressed.intersects(Pad::UP | Pad::DOWN) {
                        defense_call = (defense_call + 4) % 8;
                    }
                    if defense_call != prev {
                        audio.push(AudioEvent::PlaySfx(SfxCue::CursorMove));
                    }
                    if def_pressed.contains(Pad::A) {
                        defense_ready = true;
                        audio.push(AudioEvent::PlaySfx(SfxCue::Confirm));
                    }
                }
            }
        } else if !defense_ready && (offense_ready || cpu_timer == 0) {
            defense_ready = true;
        }

        // If defense just locked while CPU offense hasn't picked yet, resolve CPU offense immediately.
        if !off_human && !offense_ready && defense_ready {
            cursor = self.choose_cpu_offense_slot(offense);
            offense_ready = true;
            audio.push(AudioEvent::PlaySfx(SfxCue::Confirm));
        }

        if offense_ready && defense_ready {
            self.confirm_play_call(offense, cursor, defense_call, audio);
        } else {
            cpu_timer = cpu_timer.saturating_sub(1);
            self.phase = MatchPhase::PlayCall {
                offense,
                cursor,
                cpu_timer,
                defense_call,
                offense_ready,
                defense_ready,
            };
        }
    }

    pub(super) fn choose_cpu_offense_slot(&mut self, offense: TeamSide) -> u8 {
        let dist_to_goal = match offense {
            TeamSide::Away => RIGHT_GOAL_X - self.los_x,
            TeamSide::Home => self.los_x - LEFT_GOAL_X,
        };
        let pass_bias = self.team(offense).offense_style.pass_bias_pct();
        let yards_to_go = (self.first_down_x - self.los_x).abs();
        match self.rules.cpu_offense_choice(
            self.down,
            yards_to_go.round() as i32,
            dist_to_goal.round() as i32,
            pass_bias,
        ) {
            CpuPlayChoice::FieldGoal => return 9,
            CpuPlayChoice::Punt => return 8,
            CpuPlayChoice::Pass => return 4 + (next_rng(&mut self.rng) % 4) as u8,
            CpuPlayChoice::Run => return (next_rng(&mut self.rng) % 4) as u8,
            CpuPlayChoice::Default => {}
        }
        if self.down == 4 {
            if dist_to_goal <= 36.0 {
                return 9; // Field goal
            }
            return 8; // Punt
        }
        let pass_chance = if self.down == 3 && yards_to_go > 5.0 {
            80
        } else {
            pass_bias
        };
        let roll = (next_rng(&mut self.rng) % 100) as u8;
        let sub = (next_rng(&mut self.rng) % 4) as u8;
        if roll < pass_chance { 4 + sub } else { sub }
    }

    pub(super) fn confirm_play_call(
        &mut self,
        offense: TeamSide,
        cursor: u8,
        defense_call: u8,
        audio: &mut Vec<AudioEvent>,
    ) {
        if cursor == 8 {
            // Punt
            self.spawn_scrimmage_formation(offense, 0);
            audio.push(AudioEvent::PlayMusic(MusicTrack::OnField));
            self.phase = MatchPhase::KickMeter {
                offense,
                is_fg: false,
                is_pat: false,
                meter: 25,
                rising: true,
                cpu_timer: 24,
            };
            return;
        }
        if cursor == 9 {
            // Field Goal
            self.spawn_scrimmage_formation(offense, 0);
            audio.push(AudioEvent::PlayMusic(MusicTrack::OnField));
            self.phase = MatchPhase::KickMeter {
                offense,
                is_fg: true,
                is_pat: false,
                meter: 15,
                rising: true,
                cpu_timer: 26,
            };
            return;
        }
        let play_slot = cursor % 8;
        let play_guessed = play_slot == defense_call;
        let yards_to_go = ((self.first_down_x - self.los_x) * offense.dir())
            .round()
            .max(1.0) as i32;
        self.spawn_scrimmage_formation(offense, play_slot);
        self.events.push(MatchEvent::PlayStart {
            offense,
            down: self.down,
            yards_to_go,
            play_slot,
            play_guessed,
        });
        audio.push(AudioEvent::PlayMusic(MusicTrack::OnField));
        self.phase = MatchPhase::PreSnap {
            offense,
            play_slot,
            play_guessed,
            ticks: 0,
        };
    }

    pub(super) fn spawn_scrimmage_formation(&mut self, offense: TeamSide, play_slot: u8) {
        self.actors.clear();
        let defense = offense.other();
        let dir = offense.dir();
        let los = self.los_x;
        let mid_y = FIELD_WID_YDS * 0.5;
        let off_team = self.team(offense).clone();
        let def_team = self.team(defense).clone();

        // Offense 11: 0=QB, 1=RB1, 2=RB2/WR3, 3=WR1, 4=WR2, 5=TE1, 6..11=OL
        let off_specs: [(usize, ActorRole, f32, f32, u8); 11] = [
            (0, ActorRole::Qb, -2.5, 0.0, 0),
            (2, ActorRole::Rb1, -5.5, 2.0, play_slot % 4),
            (3, ActorRole::Rb2, -4.5, -3.0, (play_slot + 1) % 4),
            (6, ActorRole::Wr1, -0.8, -16.0, play_slot % 4),
            (7, ActorRole::Wr2, -0.8, 16.0, (play_slot + 2) % 4),
            (10, ActorRole::Te, -0.8, 7.5, (play_slot + 3) % 4),
            (12, ActorRole::Ol, -0.7, 0.0, 0),
            (13, ActorRole::Ol, -0.7, -2.5, 0),
            (14, ActorRole::Ol, -0.7, 2.5, 0),
            (15, ActorRole::Ol, -0.7, -5.0, 0),
            (16, ActorRole::Ol, -0.7, 5.0, 0),
        ];
        for (slot, role, dx, dy, route) in off_specs {
            let p = off_team.player(slot);
            self.actors.push(FieldActor {
                side: offense,
                roster_slot: slot,
                role,
                x: (los + dir * dx).clamp(1.0, FIELD_LEN_YDS - 1.0),
                y: (mid_y + dy).clamp(3.0, FIELD_WID_YDS - 3.0),
                vx: 0.0,
                vy: 0.0,
                max_speed: self.rules.rating_to_speed(p.max_speed),
                power: p.rushing_power,
                hit_power: p.hitting_power,
                skill: match role {
                    ActorRole::Qb => p.pass_accuracy,
                    ActorRole::Wr1 | ActorRole::Wr2 | ActorRole::Te => p.receiving,
                    _ => p.ball_control,
                },
                facing_right: offense == TeamSide::Away,
                anim_tick: 0,
                dive_timer: 0,
                stun_timer: 0,
                route_kind: route,
            });
        }

        // Defense 11: 11..14=DL, 14..18=LB, 18..22=DB
        let def_specs: [(usize, ActorRole, f32, f32); 11] = [
            (17, ActorRole::Dl, 1.2, -4.5),
            (18, ActorRole::Dl, 1.2, 0.0),
            (19, ActorRole::Dl, 1.2, 4.5),
            (20, ActorRole::Lb, 4.5, -7.0),
            (21, ActorRole::Lb, 4.5, -2.0),
            (22, ActorRole::Lb, 4.5, 2.0),
            (23, ActorRole::Lb, 4.5, 7.0),
            (24, ActorRole::Db, 5.5, -15.5),
            (25, ActorRole::Db, 5.5, 15.5),
            (26, ActorRole::Db, 11.5, -6.5),
            (27, ActorRole::Db, 11.5, 6.5),
        ];
        for (slot, role, dx, dy) in def_specs {
            let p = def_team.player(slot);
            self.actors.push(FieldActor {
                side: defense,
                roster_slot: slot,
                role,
                x: (los + dir * dx).clamp(1.0, FIELD_LEN_YDS - 1.0),
                y: (mid_y + dy).clamp(3.0, FIELD_WID_YDS - 3.0),
                vx: 0.0,
                vy: 0.0,
                max_speed: self.rules.rating_to_speed(p.max_speed),
                power: p.rushing_power,
                hit_power: p.hitting_power,
                skill: p.pass_interceptions,
                facing_right: defense == TeamSide::Away,
                anim_tick: 0,
                dive_timer: 0,
                stun_timer: 0,
                route_kind: 0,
            });
        }

        self.ball = BallState {
            x: los,
            y: mid_y,
            z: 0.0,
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            carrier: Some(0),
            in_flight: false,
            target_actor: None,
            is_kick: false,
        };
        self.pass_target = 3; // WR1
        self.user_actor = 0;
        self.defense_user_actor = 15; // MLB
        self.track_camera(los);
    }

    pub(super) fn snap_ball(
        &mut self,
        offense: TeamSide,
        play_slot: u8,
        play_guessed: bool,
        audio: &mut Vec<AudioEvent>,
    ) {
        let play = self.play_for(offense, play_slot);
        let is_pass = play.is_pass;
        let run_carrier = usize::from(play.run_carrier_actor).min(5);
        self.events.push(MatchEvent::Snap {
            offense,
            play_slot,
            is_pass,
            play_guessed,
        });
        audio.push(AudioEvent::PlaySfx(SfxCue::Hike));
        if !is_pass {
            // Hand off directly to the play's designated ball carrier.
            self.ball.carrier = Some(run_carrier);
            if self.control.is_human(offense) {
                self.user_actor = run_carrier;
            }
        } else {
            self.ball.carrier = Some(0);
            if self.control.is_human(offense) {
                self.user_actor = 0;
            }
        }
        self.phase = MatchPhase::LivePlay {
            offense,
            play_slot,
            is_pass,
            play_guessed,
            ticks: 0,
            pass_thrown: false,
            pass_caught: false,
        };
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn step_live_play(
        &mut self,
        offense: TeamSide,
        play_slot: u8,
        is_pass: bool,
        play_guessed: bool,
        ticks: u16,
        mut pass_thrown: bool,
        mut pass_caught: bool,
        p1: Pad,
        p1_pressed: Pad,
        p2: Pad,
        p2_pressed: Pad,
        audio: &mut Vec<AudioEvent>,
    ) {
        self.advance_game_clock(audio);
        let (off_pad, off_pressed) = self.side_input(offense, p1, p1_pressed, p2, p2_pressed);
        let (def_pad, def_pressed) =
            self.side_input(offense.other(), p1, p1_pressed, p2, p2_pressed);

        let qb_behind_los = self.ball.carrier == Some(0)
            && match offense {
                TeamSide::Away => self.actors[0].x <= self.los_x + 0.5,
                TeamSide::Home => self.actors[0].x >= self.los_x - 0.5,
            };
        let in_pass_coverage = is_pass && !pass_thrown && qb_behind_los;

        // Pass play pre-throw controls & route running
        if is_pass && !pass_thrown {
            self.update_pass_routes(offense, ticks);
            if self.control.is_human(offense) {
                if qb_behind_los && off_pressed.contains(Pad::B) {
                    self.pass_target = match self.pass_target {
                        3 => 4,
                        4 => 5,
                        5 => 1,
                        _ => 3,
                    };
                    audio.push(AudioEvent::PlaySfx(SfxCue::CursorMove));
                }
                if qb_behind_los && off_pressed.contains(Pad::A) {
                    self.throw_pass(offense, self.pass_target, audio);
                    pass_thrown = true;
                }
            } else if qb_behind_los && ticks >= 50 {
                // CPU QB picks the most open receiver (maximizing separation from nearest DB)
                let target = self.pick_open_receiver(offense);
                self.pass_target = target;
                self.throw_pass(offense, target, audio);
                pass_thrown = true;
            }
        }

        // Airborne forward pass physics
        if self.ball.in_flight && !self.ball.is_kick {
            self.update_pass_routes(offense, ticks);
            // Let human offense guide the targeted receiver toward the ball for clutch catches
            if self.control.is_human(offense)
                && let Some(tgt) = self.ball.target_actor
                && tgt < 11
            {
                self.user_actor = tgt;
                let (ix, iy) = super::physics::dpad_vec(off_pad);
                if ix != 0.0 || iy != 0.0 {
                    let a = &mut self.actors[tgt];
                    a.x = (a.x + ix * a.max_speed * 1.15).clamp(1.0, FIELD_LEN_YDS - 1.0);
                    a.y = (a.y + iy * a.max_speed * 1.15).clamp(1.0, FIELD_WID_YDS - 1.0);
                    a.anim_tick = a.anim_tick.wrapping_add(1);
                }
            }
            self.ball.x += self.ball.vx;
            self.ball.y += self.ball.vy;
            self.ball.z += self.ball.vz;
            self.ball.vz -= 0.042;
            self.track_camera(self.ball.x);
            self.step_defense_pursuit(offense, play_guessed, false, def_pad, def_pressed, audio);

            if self.ball.z <= 0.0 {
                self.ball.z = 0.0;
                self.ball.in_flight = false;
                if self.resolve_pass_arrival(offense, audio) {
                    pass_caught = true;
                } else {
                    return;
                }
            } else {
                self.phase = MatchPhase::LivePlay {
                    offense,
                    play_slot,
                    is_pass,
                    play_guessed,
                    ticks: ticks + 1,
                    pass_thrown,
                    pass_caught,
                };
                return;
            }
        }

        self.step_carrier_and_defense(
            offense,
            play_guessed,
            in_pass_coverage,
            p1,
            p1_pressed,
            p2,
            p2_pressed,
            audio,
            false,
        );
        if matches!(self.phase, MatchPhase::LivePlay { .. }) {
            self.phase = MatchPhase::LivePlay {
                offense,
                play_slot,
                is_pass,
                play_guessed,
                ticks: ticks + 1,
                pass_thrown,
                pass_caught,
            };
        }
    }

    fn pick_open_receiver(&mut self, _offense: TeamSide) -> usize {
        let candidates = [3usize, 4, 5, 1];
        let mut best_idx = 3usize;
        let mut best_sep = -1.0_f32;
        for &cand in &candidates {
            let rx = self.actors[cand].x;
            let ry = self.actors[cand].y;
            let mut min_def = f32::MAX;
            for def in &self.actors[11..] {
                min_def = min_def.min(dist2d(rx, ry, def.x, def.y));
            }
            let jitter = ((next_rng(&mut self.rng) % 10) as f32) * 0.15;
            if min_def + jitter > best_sep {
                best_sep = min_def + jitter;
                best_idx = cand;
            }
        }
        best_idx
    }

    fn update_pass_routes(&mut self, offense: TeamSide, ticks: u16) {
        let dir = offense.dir();
        for idx in 1..6usize {
            if self.ball.carrier == Some(idx) {
                continue;
            }
            let a = &mut self.actors[idx];
            let (tx, ty) = match a.role {
                ActorRole::Wr1 => {
                    let cut_y = if ticks < 40 {
                        a.y
                    } else if a.route_kind.is_multiple_of(2) {
                        FIELD_WID_YDS * 0.45
                    } else {
                        5.0
                    };
                    (
                        (a.x + dir * 2.5).clamp(LEFT_GOAL_X - 4.0, RIGHT_GOAL_X + 4.0),
                        cut_y,
                    )
                }
                ActorRole::Wr2 => {
                    let cut_y = if ticks < 45 {
                        a.y
                    } else if a.route_kind.is_multiple_of(2) {
                        FIELD_WID_YDS * 0.55
                    } else {
                        FIELD_WID_YDS - 5.0
                    };
                    (
                        (a.x + dir * 2.5).clamp(LEFT_GOAL_X - 4.0, RIGHT_GOAL_X + 4.0),
                        cut_y,
                    )
                }
                ActorRole::Te => (
                    (a.x + dir * 2.0).clamp(LEFT_GOAL_X - 3.0, RIGHT_GOAL_X + 3.0),
                    FIELD_WID_YDS * 0.5 + if ticks > 35 { -4.0 } else { 4.0 },
                ),
                ActorRole::Rb1 | ActorRole::Rb2 => (
                    (a.x + dir * 1.4).clamp(LEFT_GOAL_X, RIGHT_GOAL_X),
                    if idx == 1 { FIELD_WID_YDS - 8.0 } else { 8.0 },
                ),
                _ => (a.x, a.y),
            };
            steer_toward(a, tx, ty, 0.92);
        }
    }

    fn throw_pass(&mut self, offense: TeamSide, target_idx: usize, audio: &mut Vec<AudioEvent>) {
        let qb = self.actors[0];
        let tgt = self.actors[target_idx];
        let qb_data = self.team(offense).player(0);
        let speed = 0.42 + (f32::from(qb_data.pass_speed) / 300.0);
        let lead_x = (tgt.x + tgt.vx * 18.0).clamp(2.0, FIELD_LEN_YDS - 2.0);
        let lead_y = (tgt.y + tgt.vy * 18.0).clamp(2.0, FIELD_WID_YDS - 2.0);
        let dx = lead_x - qb.x;
        let dy = lead_y - qb.y;
        let dist = (dx * dx + dy * dy).sqrt().max(2.0);
        let ticks = (dist / speed).clamp(16.0, 56.0);

        self.ball.x = qb.x;
        self.ball.y = qb.y;
        self.ball.z = 0.5;
        self.ball.vx = dx / ticks;
        self.ball.vy = dy / ticks;
        self.ball.vz = 0.021 * ticks;
        self.ball.carrier = None;
        self.ball.in_flight = true;
        self.ball.target_actor = Some(target_idx);
        self.ball.is_kick = false;
        audio.push(AudioEvent::PlaySfx(SfxCue::PassThrow));
    }

    /// Returns `true` if caught by offense (play continues), `false` if incomplete/intercepted.
    fn resolve_pass_arrival(&mut self, offense: TeamSide, audio: &mut Vec<AudioEvent>) -> bool {
        let bx = self.ball.x;
        let by = self.ball.y;
        // Find nearest offensive receiver and nearest defender.
        let mut best_off = (self.pass_target, f32::MAX);
        for (i, a) in self.actors[1..6].iter().enumerate() {
            let idx = i + 1;
            let d = dist2d(a.x, a.y, bx, by);
            if d < best_off.1 {
                best_off = (idx, d);
            }
        }
        let mut best_def = (18usize, f32::MAX);
        for (i, a) in self.actors[11..].iter().enumerate() {
            let idx = i + 11;
            let d = dist2d(a.x, a.y, bx, by);
            if d < best_def.1 {
                best_def = (idx, d);
            }
        }

        let qb_acc = self.team(offense).player(0).pass_accuracy;
        let rec_skill = self.actors[best_off.0].skill;
        let def_int = self.actors[best_def.0].skill;

        if best_def.1 < 2.2 && best_def.1 + 0.5 < best_off.1 {
            let int_roll = (next_rng(&mut self.rng) % 100) as u8;
            if int_roll < self.rules.interception_chance(def_int) {
                // INTERCEPTION!
                self.stats_mut(offense).turnovers += 1;
                let new_off = offense.other();
                self.possession = new_off;
                self.down = 1;
                self.los_x = bx.clamp(LEFT_GOAL_X + 5.0, RIGHT_GOAL_X - 5.0);
                self.first_down_x =
                    (self.los_x + new_off.dir() * 10.0).clamp(LEFT_GOAL_X, RIGHT_GOAL_X);
                self.events.push(MatchEvent::PlayEnd {
                    offense,
                    gain: 0,
                    first_down: false,
                    turnover: true,
                    incomplete: false,
                    sack: false,
                });
                audio.push(AudioEvent::PlaySfx(SfxCue::Whistle));
                audio.push(AudioEvent::PlayMusic(MusicTrack::Turnover));
                self.enter_banner(
                    "INTERCEPTED!",
                    &format!("{} BALL", self.team(new_off).code),
                    95,
                    PostBannerAction::PlayCall,
                    audio,
                );
                return false;
            }
        }

        let catch_chance = self.rules.catch_chance(qb_acc, rec_skill);
        let roll = (next_rng(&mut self.rng) % 100) as u8;
        if best_off.1 <= 4.2 && roll < catch_chance {
            self.ball.carrier = Some(best_off.0);
            self.actors[best_off.0].x = bx;
            self.actors[best_off.0].y = by;
            if self.control.is_human(offense) {
                self.user_actor = best_off.0;
            }
            audio.push(AudioEvent::PlaySfx(SfxCue::Catch));
            true
        } else {
            audio.push(AudioEvent::PlaySfx(SfxCue::Incomplete));
            self.finish_down(offense, self.los_x, false, true, false, audio);
            false
        }
    }
}
