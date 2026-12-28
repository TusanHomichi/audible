//! Top-level deterministic 60 Hz [`GameSession`] uniting Audible's verified
//! [`crate::StartMachine`] startup sequence with Preseason, Season, All-Star,
//! Team Data, and live on-field football gameplay.

use std::sync::Arc;

use crate::audio::{AudioEvent, MusicTrack, SfxCue};
use crate::field::{ControlMode, MatchState, TeamSide};
use crate::league::{LeagueData, ROSTER_SLOTS};
use crate::pad::Pad;
mod render;
use crate::rules::{MatchEvent, MatchRules, VanillaRules};
use crate::start::{StartEvent, StartMachine, StartStage, StartupCondition};

pub(super) const MAIN_MENU_LABELS: [&str; 4] =
    ["PRESEASON", "SEASON GAME", "ALL-STAR", "TEAM DATA"];

/// Season standings record for one team.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Standing {
    /// Games won.
    pub wins: u8,
    /// Games lost.
    pub losses: u8,
    /// Games tied.
    pub ties: u8,
}

/// Active screen of [`GameSession`].
#[derive(Debug, Clone)]
pub enum GameScreen {
    /// Oracle-verified power-on -> boot -> intro -> title -> 4-choice main menu.
    Startup,
    /// Nested Preseason mode sub-menu (`MAN VS COM`, `COM VS MAN`, `COM VS COM`).
    PreseasonMode {
        /// Highlighted mode row (`0..=2`).
        cursor: u8,
    },
    /// 28-team 3-column conference Select Team grid (`PRESEASON SELECT TEAM`).
    PreseasonSelect {
        /// Visiting team index (`0..28`).
        away_idx: usize,
        /// Home team index (`0..28`).
        home_idx: usize,
        /// `false` = picking Team 1 (Away), `true` = picking Team 2 (Home).
        picking_home: bool,
        /// Selected control mode.
        control: ControlMode,
    },
    /// 17-week Season hub using `schedule.json` and standings.
    SeasonHub {
        /// Current week index (`0..17`).
        week: usize,
        /// Highlighted game index within the current week.
        game_cursor: usize,
        /// Recorded scores for played/simulated games (`week -> game -> Option<(away, home)>`).
        results: Vec<Vec<Option<(u16, u16)>>>,
        /// Cumulative standings across all 28 teams.
        standings: Vec<Standing>,
    },
    /// Team roster & playbook browser (`TEAM DATA`).
    TeamData {
        /// Selected team index (`0..28`).
        team_idx: usize,
        /// Scroll offset within the 30-slot roster (`0..30`).
        slot_cursor: usize,
        /// `false` = roster view, `true` = 8-play playbook view.
        show_playbook: bool,
    },
    /// Active 60 Hz football match.
    Match {
        /// Live match simulation.
        state: Box<MatchState>,
        /// Optional `(week, game_idx)` back-reference when launched from Season mode.
        season_context: Option<(usize, usize, SeasonReturn)>,
    },
}

/// Preserved season state while playing one scheduled Season matchup.
#[derive(Debug, Clone)]
pub struct SeasonReturn {
    /// Results grid prior to the match.
    pub results: Vec<Vec<Option<(u16, u16)>>>,
    /// Standings prior to the match.
    pub standings: Vec<Standing>,
}

/// Deterministic Bevy-free game session running at 60 Hz.
#[derive(Debug, Clone)]
pub struct GameSession {
    league: LeagueData,
    rules: Arc<dyn MatchRules>,
    startup: StartMachine,
    screen: GameScreen,
    audio_queue: Vec<AudioEvent>,
    match_events: Vec<MatchEvent>,
    prev_pad: Pad,
    frame: u64,
    rng: u64,
    active_music: Option<MusicTrack>,
}

impl GameSession {
    /// Creates a new game session starting at verified power-on for `condition`
    /// using [`VanillaRules`].
    #[must_use]
    pub fn new(league: LeagueData, condition: StartupCondition) -> Self {
        Self::with_rules(league, condition, Arc::new(VanillaRules))
    }

    /// Creates a new game session with a custom deterministic [`MatchRules`]
    /// implementation (for example compiled `kit-expr` pack overrides).
    #[must_use]
    pub fn with_rules(
        league: LeagueData,
        condition: StartupCondition,
        rules: Arc<dyn MatchRules>,
    ) -> Self {
        Self {
            league,
            rules,
            startup: StartMachine::new(condition),
            screen: GameScreen::Startup,
            audio_queue: Vec::new(),
            match_events: Vec::new(),
            prev_pad: Pad::EMPTY,
            frame: 0,
            rng: 0x0026_A0D1_B1E5_0001,
            active_music: None,
        }
    }

    /// Returns the mounted [`LeagueData`].
    #[must_use]
    pub const fn league(&self) -> &LeagueData {
        &self.league
    }

    /// Returns the active [`MatchRules`] seam.
    #[must_use]
    pub fn rules(&self) -> &Arc<dyn MatchRules> {
        &self.rules
    }

    /// Returns the underlying verified [`StartMachine`].
    #[must_use]
    pub const fn startup(&self) -> &StartMachine {
        &self.startup
    }

    /// Returns the active [`GameScreen`].
    #[must_use]
    pub const fn screen(&self) -> &GameScreen {
        &self.screen
    }

    /// Returns the total 60 Hz frames stepped since boot.
    #[must_use]
    pub const fn frame(&self) -> u64 {
        self.frame
    }

    /// Drains all queued [`AudioEvent`]s emitted since the last call.
    pub fn drain_audio_events(&mut self) -> Vec<AudioEvent> {
        core::mem::take(&mut self.audio_queue)
    }

    /// Drains all deterministic [`MatchEvent`]s emitted since the last call.
    pub fn drain_match_events(&mut self) -> Vec<MatchEvent> {
        core::mem::take(&mut self.match_events)
    }

    /// Queues an audio event from a host or mod command.
    pub fn push_audio_event(&mut self, event: AudioEvent) {
        if let AudioEvent::PlayMusic(track) = event {
            self.active_music = Some(track);
        }
        self.audio_queue.push(event);
    }

    /// Returns `(away_score, home_score)` if a match is currently active.
    #[must_use]
    pub fn match_scores(&self) -> Option<(u16, u16)> {
        match &self.screen {
            GameScreen::Match { state, .. } => Some(state.scores()),
            _ => None,
        }
    }

    /// Awards host/mod-granted bonus points to `side` during an active,
    /// in-progress match.
    ///
    /// Returns `false` if not in a match or if the match has already reached
    /// [`MatchPhase::FinalScore`].
    pub fn award_bonus_points(&mut self, side: TeamSide, points: u16) -> bool {
        let GameScreen::Match { state, .. } = &mut self.screen else {
            return false;
        };
        state.award_bonus_points(side, points)
    }

    /// Displays a non-intrusive mod banner HUD overlay during an active match
    /// without altering match phase, pause state, or RNG.
    pub fn show_mod_banner(&mut self, title: &str, detail: &str, ticks: u16) -> bool {
        let GameScreen::Match { state, .. } = &mut self.screen else {
            return false;
        };
        state.show_mod_banner(title, detail, ticks)
    }

    /// Returns the active non-intrusive mod banner overlay `(title, detail, remaining_ticks)`, if any.
    #[must_use]
    pub fn mod_banner(&self) -> Option<(&str, &str, u16)> {
        let GameScreen::Match { state, .. } = &self.screen else {
            return None;
        };
        state.mod_banner()
    }

    fn emit_music(&mut self, track: MusicTrack) {
        if self.active_music != Some(track) {
            self.active_music = Some(track);
            self.audio_queue.push(AudioEvent::PlayMusic(track));
        }
    }

    fn emit_sfx(&mut self, cue: SfxCue) {
        self.audio_queue.push(AudioEvent::PlaySfx(cue));
    }

    /// Advances the entire game session by one 60 Hz frame for Player 1 `raw_pad`.
    pub fn step(&mut self, raw_pad: Pad) {
        self.step_two_player(raw_pad, Pad::EMPTY);
    }

    /// Advances the entire game session by one 60 Hz frame with independent
    /// Player 1 and Player 2 controllers.
    pub fn step_two_player(&mut self, raw_p1: Pad, raw_p2: Pad) {
        // Guard against impossible opposite D-pad chords (hardware physical lock).
        let pad = sanitize_dpad(raw_p1);
        let p2 = sanitize_dpad(raw_p2);
        let pressed = pad & !self.prev_pad;
        self.prev_pad = pad;
        self.frame = self.frame.wrapping_add(1);

        match &mut self.screen {
            GameScreen::Startup => {
                self.step_startup(pad);
            }
            GameScreen::PreseasonMode { .. } => {
                self.step_preseason_mode(pressed);
            }
            GameScreen::PreseasonSelect { .. } => {
                self.step_preseason_select(pressed);
            }
            GameScreen::SeasonHub { .. } => {
                self.step_season_hub(pressed);
            }
            GameScreen::TeamData { .. } => {
                self.step_team_data(pressed);
            }
            GameScreen::Match { .. } => {
                self.step_match(pad, pressed, p2);
            }
        }
    }

    fn step_startup(&mut self, pad: Pad) {
        match self.startup.step(pad) {
            Ok(step) => match step.event {
                StartEvent::BootCompleted => {
                    self.emit_music(MusicTrack::Title);
                }
                StartEvent::IntroSkipped | StartEvent::TitleConfirmed => {
                    self.emit_sfx(SfxCue::Confirm);
                }
                StartEvent::MenuEntered => {
                    self.emit_music(MusicTrack::Menu);
                }
                StartEvent::Menu(ev) => match ev {
                    crate::CursorEvent::Moved { .. } => self.emit_sfx(SfxCue::CursorMove),
                    crate::CursorEvent::Exited { selected } => {
                        self.emit_sfx(SfxCue::Confirm);
                        self.enter_main_choice(selected);
                    }
                    crate::CursorEvent::Unchanged | crate::CursorEvent::Stalled => {}
                },
                _ => {}
            },
            Err(crate::StartError::DemoModeUnsupported) => {
                // Loop cleanly back to Title screen instead of stranding an interactive player.
                self.startup.reset(self.startup.startup_condition());
            }
            Err(_) => {}
        }
    }

    fn enter_main_choice(&mut self, selected: u8) {
        match selected {
            0 => {
                self.screen = GameScreen::PreseasonMode { cursor: 0 };
            }
            1 => {
                let results = self
                    .league
                    .schedule
                    .iter()
                    .map(|w| vec![None; w.len()])
                    .collect();
                let standings = vec![Standing::default(); self.league.teams.len()];
                self.screen = GameScreen::SeasonHub {
                    week: 0,
                    game_cursor: 0,
                    results,
                    standings,
                };
            }
            2 => {
                // All-Star: Conference 0 All-Stars vs Conference 1 All-Stars
                let away = self.league.build_all_star_team(0);
                let home = self.league.build_all_star_team(1);
                let match_state = MatchState::with_rules(
                    &self.league,
                    away,
                    home,
                    ControlMode::PlayerAway,
                    self.frame ^ 0x5042_0001,
                    Arc::clone(&self.rules),
                );
                self.active_music = None;
                self.screen = GameScreen::Match {
                    state: Box::new(match_state),
                    season_context: None,
                };
            }
            _ => {
                self.screen = GameScreen::TeamData {
                    team_idx: 0,
                    slot_cursor: 0,
                    show_playbook: false,
                };
            }
        }
    }

    fn return_to_main_menu(&mut self) {
        // Fast-forward StartMachine straight into the interactive 4-choice menu
        // while preserving valid StartupCondition semantics.
        let mut fresh = StartMachine::new(StartupCondition::ValidExisting);
        while fresh.stage() != StartStage::Menu {
            let input = match fresh.stage() {
                StartStage::Intro | StartStage::Title => {
                    if fresh.clock().host_frame().is_multiple_of(2) {
                        Pad::START
                    } else {
                        Pad::EMPTY
                    }
                }
                _ => Pad::EMPTY,
            };
            let _ = fresh.step(input);
        }
        self.startup = fresh;
        self.screen = GameScreen::Startup;
        self.emit_music(MusicTrack::Menu);
    }

    fn step_preseason_mode(&mut self, pressed: Pad) {
        let GameScreen::PreseasonMode { mut cursor } = self.screen else {
            return;
        };
        if pressed.contains(Pad::B) {
            self.emit_sfx(SfxCue::Cancel);
            self.return_to_main_menu();
            return;
        }
        if pressed.contains(Pad::UP) {
            cursor = (cursor + 5) % 6;
            self.emit_sfx(SfxCue::CursorMove);
        } else if pressed.contains(Pad::DOWN) {
            cursor = (cursor + 1) % 6;
            self.emit_sfx(SfxCue::CursorMove);
        } else if pressed.intersects(Pad::A | Pad::START) {
            let control = ControlMode::PRESEASON_MODES
                [usize::from(cursor) % ControlMode::PRESEASON_MODES.len()];
            self.emit_sfx(SfxCue::Confirm);
            self.screen = GameScreen::PreseasonSelect {
                away_idx: 0,
                home_idx: 1.min(self.league.teams.len().saturating_sub(1)),
                picking_home: false,
                control,
            };
            return;
        }
        self.screen = GameScreen::PreseasonMode { cursor };
    }

    fn step_preseason_select(&mut self, pressed: Pad) {
        let team_count = self.league.teams.len().max(1);
        let GameScreen::PreseasonSelect {
            mut away_idx,
            mut home_idx,
            mut picking_home,
            control,
        } = self.screen
        else {
            return;
        };

        if pressed.contains(Pad::B) {
            self.emit_sfx(SfxCue::Cancel);
            if picking_home {
                picking_home = false;
            } else {
                self.screen = GameScreen::PreseasonMode { cursor: 0 };
                return;
            }
        }
        let active = if picking_home {
            &mut home_idx
        } else {
            &mut away_idx
        };
        if pressed.contains(Pad::UP) {
            *active = (*active + team_count - 1) % team_count;
            self.emit_sfx(SfxCue::CursorMove);
        } else if pressed.contains(Pad::DOWN) {
            *active = (*active + 1) % team_count;
            self.emit_sfx(SfxCue::CursorMove);
        } else if pressed.contains(Pad::LEFT) {
            *active = (*active + team_count - 5) % team_count;
            self.emit_sfx(SfxCue::CursorMove);
        } else if pressed.contains(Pad::RIGHT) {
            *active = (*active + 5) % team_count;
            self.emit_sfx(SfxCue::CursorMove);
        }

        if pressed.contains(Pad::START) || (pressed.contains(Pad::A) && picking_home) {
            if away_idx == home_idx && team_count > 1 {
                home_idx = (home_idx + 1) % team_count;
            }
            self.emit_sfx(SfxCue::Confirm);
            let away = self.league.teams[away_idx].clone();
            let home = self.league.teams[home_idx].clone();
            let match_state = MatchState::with_rules(
                &self.league,
                away,
                home,
                control,
                self.frame ^ 0xABCD_1234,
                Arc::clone(&self.rules),
            );
            self.active_music = None;
            self.screen = GameScreen::Match {
                state: Box::new(match_state),
                season_context: None,
            };
            return;
        } else if pressed.contains(Pad::A) {
            picking_home = true;
            if home_idx == away_idx && team_count > 1 {
                home_idx = (away_idx + 1) % team_count;
            }
            self.emit_sfx(SfxCue::Confirm);
        }

        self.screen = GameScreen::PreseasonSelect {
            away_idx,
            home_idx,
            picking_home,
            control,
        };
    }

    fn step_season_hub(&mut self, pressed: Pad) {
        if pressed.contains(Pad::B) {
            self.emit_sfx(SfxCue::Cancel);
            self.return_to_main_menu();
            return;
        }
        let week_count = self.league.schedule.len().max(1);
        let GameScreen::SeasonHub {
            mut week,
            mut game_cursor,
            mut results,
            mut standings,
        } = core::mem::replace(&mut self.screen, GameScreen::Startup)
        else {
            return;
        };

        let games_in_week = self.league.schedule.get(week).map_or(0, Vec::len);

        if pressed.contains(Pad::LEFT) {
            week = (week + week_count - 1) % week_count;
            game_cursor = 0;
            self.emit_sfx(SfxCue::CursorMove);
        } else if pressed.contains(Pad::RIGHT) {
            week = (week + 1) % week_count;
            game_cursor = 0;
            self.emit_sfx(SfxCue::CursorMove);
        } else if pressed.contains(Pad::UP) && games_in_week > 0 {
            game_cursor = (game_cursor + games_in_week - 1) % games_in_week;
            self.emit_sfx(SfxCue::CursorMove);
        } else if pressed.contains(Pad::DOWN) && games_in_week > 0 {
            game_cursor = (game_cursor + 1) % games_in_week;
            self.emit_sfx(SfxCue::CursorMove);
        } else if pressed.contains(Pad::SELECT) && games_in_week > 0 {
            // Simulate all unplayed games in the current week deterministically!
            for slot in results[week].iter_mut().take(games_in_week) {
                if slot.is_none() {
                    let (a_pts, h_pts) = self.sim_quick_score();
                    *slot = Some((a_pts, h_pts));
                }
            }
            standings =
                recompute_standings(&self.league.schedule, &results, self.league.teams.len());
            self.emit_sfx(SfxCue::Confirm);
        } else if pressed.intersects(Pad::A | Pad::START) && games_in_week > 0 {
            let pairing = self.league.schedule[week][game_cursor];
            let away = self.league.teams[usize::from(pairing.away)].clone();
            let home = self.league.teams[usize::from(pairing.home)].clone();
            let match_state = MatchState::with_rules(
                &self.league,
                away,
                home,
                ControlMode::PlayerAway,
                self.frame ^ ((week as u64) << 16) ^ (game_cursor as u64),
                Arc::clone(&self.rules),
            );
            self.emit_sfx(SfxCue::Confirm);
            self.active_music = None;
            self.screen = GameScreen::Match {
                state: Box::new(match_state),
                season_context: Some((week, game_cursor, SeasonReturn { results, standings })),
            };
            return;
        }

        self.screen = GameScreen::SeasonHub {
            week,
            game_cursor,
            results,
            standings,
        };
    }

    fn step_team_data(&mut self, pressed: Pad) {
        if pressed.contains(Pad::B) {
            self.emit_sfx(SfxCue::Cancel);
            self.return_to_main_menu();
            return;
        }
        let team_count = self.league.teams.len().max(1);
        let GameScreen::TeamData {
            mut team_idx,
            mut slot_cursor,
            mut show_playbook,
        } = self.screen
        else {
            return;
        };
        if pressed.contains(Pad::LEFT) {
            team_idx = (team_idx + team_count - 1) % team_count;
            self.emit_sfx(SfxCue::CursorMove);
        } else if pressed.contains(Pad::RIGHT) {
            team_idx = (team_idx + 1) % team_count;
            self.emit_sfx(SfxCue::CursorMove);
        } else if pressed.contains(Pad::UP) && !show_playbook {
            slot_cursor = (slot_cursor + ROSTER_SLOTS - 1) % ROSTER_SLOTS;
            self.emit_sfx(SfxCue::CursorMove);
        } else if pressed.contains(Pad::DOWN) && !show_playbook {
            slot_cursor = (slot_cursor + 1) % ROSTER_SLOTS;
            self.emit_sfx(SfxCue::CursorMove);
        } else if pressed.intersects(Pad::A | Pad::SELECT) {
            show_playbook = !show_playbook;
            self.emit_sfx(SfxCue::Confirm);
        }
        self.screen = GameScreen::TeamData {
            team_idx,
            slot_cursor,
            show_playbook,
        };
    }

    fn step_match(&mut self, pad: Pad, pressed: Pad, p2: Pad) {
        let mut finished_exit = false;
        if let GameScreen::Match { state, .. } = &mut self.screen {
            if state.is_finished() {
                if pressed.intersects(Pad::A | Pad::B | Pad::START) {
                    finished_exit = true;
                }
            } else {
                let mut events = Vec::new();
                state.step_two_player(pad, p2, &mut events);
                for ev in events {
                    if let AudioEvent::PlayMusic(track) = ev {
                        self.active_music = Some(track);
                    }
                    self.audio_queue.push(ev);
                }
                self.match_events.extend(state.drain_match_events());
            }
        }

        if finished_exit {
            let GameScreen::Match {
                state,
                season_context,
            } = core::mem::replace(&mut self.screen, GameScreen::Startup)
            else {
                return;
            };
            self.emit_sfx(SfxCue::Confirm);
            if let Some((week, game_idx, mut ret)) = season_context {
                let (a_pts, h_pts) = state.scores();
                ret.results[week][game_idx] = Some((a_pts, h_pts));
                ret.standings = recompute_standings(
                    &self.league.schedule,
                    &ret.results,
                    self.league.teams.len(),
                );
                self.screen = GameScreen::SeasonHub {
                    week,
                    game_cursor: game_idx,
                    results: ret.results,
                    standings: ret.standings,
                };
                self.emit_music(MusicTrack::Menu);
            } else {
                self.return_to_main_menu();
            }
        }
    }

    fn sim_quick_score(&mut self) -> (u16, u16) {
        let mut next = || {
            self.rng = self.rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.rng;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let tds_a = (next() % 5) as u16;
        let fgs_a = (next() % 3) as u16;
        let tds_h = (next() % 5) as u16;
        let fgs_h = (next() % 3) as u16;
        let td_total = self
            .rules
            .score_points(crate::rules::ScoreKind::Touchdown)
            .saturating_add(self.rules.score_points(crate::rules::ScoreKind::ExtraPoint));
        let fg_pts = self.rules.score_points(crate::rules::ScoreKind::FieldGoal);
        (
            tds_a
                .saturating_mul(td_total)
                .saturating_add(fgs_a.saturating_mul(fg_pts)),
            tds_h
                .saturating_mul(td_total)
                .saturating_add(fgs_h.saturating_mul(fg_pts)),
        )
    }
}

fn sanitize_dpad(pad: Pad) -> Pad {
    let mut bits = pad.to_serial_bits();
    if (bits & (Pad::UP.to_serial_bits() | Pad::DOWN.to_serial_bits()))
        == (Pad::UP.to_serial_bits() | Pad::DOWN.to_serial_bits())
    {
        bits &= !Pad::DOWN.to_serial_bits();
    }
    if (bits & (Pad::LEFT.to_serial_bits() | Pad::RIGHT.to_serial_bits()))
        == (Pad::LEFT.to_serial_bits() | Pad::RIGHT.to_serial_bits())
    {
        bits &= !Pad::RIGHT.to_serial_bits();
    }
    Pad::from_serial_bits(bits)
}

fn recompute_standings(
    schedule: &[Vec<crate::league::ScheduleGame>],
    results: &[Vec<Option<(u16, u16)>>],
    team_count: usize,
) -> Vec<Standing> {
    let mut standings = vec![Standing::default(); team_count];
    for (week_games, week_results) in schedule.iter().zip(results.iter()) {
        for (game, score) in week_games.iter().zip(week_results.iter()) {
            if let Some((a_pts, h_pts)) = *score {
                record_standing(
                    &mut standings,
                    usize::from(game.away),
                    usize::from(game.home),
                    a_pts,
                    h_pts,
                );
            }
        }
    }
    standings
}

fn record_standing(standings: &mut [Standing], away: usize, home: usize, a_pts: u16, h_pts: u16) {
    if away >= standings.len() || home >= standings.len() {
        return;
    }
    if a_pts > h_pts {
        standings[away].wins += 1;
        standings[home].losses += 1;
    } else if h_pts > a_pts {
        standings[home].wins += 1;
        standings[away].losses += 1;
    } else {
        standings[away].ties += 1;
        standings[home].ties += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::MatchPhase;
    use crate::ppu::FrameBuffer;

    fn boot_to_menu(session: &mut GameSession) {
        while session.startup().stage() != StartStage::Menu {
            let input = match session.startup().stage() {
                StartStage::Intro | StartStage::Title => {
                    if session.frame().is_multiple_of(2) {
                        Pad::START
                    } else {
                        Pad::EMPTY
                    }
                }
                _ => Pad::EMPTY,
            };
            session.step(input);
        }
    }

    #[test]
    fn full_preseason_flow_runs_deterministically_and_renders_256x240_frames() {
        let mut a = GameSession::new(
            LeagueData::minimal_default(),
            StartupCondition::ValidExisting,
        );
        let mut b = GameSession::new(
            LeagueData::minimal_default(),
            StartupCondition::ValidExisting,
        );
        let mut fb_a = FrameBuffer::new();
        let mut fb_b = FrameBuffer::new();

        for s in [&mut a, &mut b] {
            boot_to_menu(s);
            // Select row 0 (PRESEASON) -> PreseasonMode -> PreseasonSelect -> Match
            s.step(Pad::A);
            assert!(matches!(s.screen(), GameScreen::PreseasonMode { .. }));
            s.step(Pad::EMPTY);
            s.step(Pad::A);
            assert!(matches!(s.screen(), GameScreen::PreseasonSelect { .. }));
            // Launch kickoff with Start
            s.step(Pad::EMPTY);
            s.step(Pad::START);
            assert!(matches!(s.screen(), GameScreen::Match { .. }));
            // Advance through coin toss, kickoff meter, kickoff return, play call, snap, and live play
            for f in 0..420u32 {
                let pad = if f % 35 == 0 { Pad::A } else { Pad::RIGHT };
                s.step(pad);
            }
        }

        a.render(&mut fb_a);
        b.render(&mut fb_b);
        assert_eq!(
            fb_a.as_rgb24(),
            fb_b.as_rgb24(),
            "simulation & PPU render must be deterministic"
        );
        assert!(fb_a.as_rgb24().iter().any(|&px| px != 0));
        let events_a = a.drain_audio_events();
        assert!(
            !events_a.is_empty(),
            "expected RP2A03 audio events during gameplay"
        );
    }

    #[test]
    fn season_all_star_and_team_data_modes_are_reachable_from_verified_menu() {
        for (choice, check) in [(1u8, "season"), (2u8, "all_star"), (3u8, "team_data")] {
            let mut s = GameSession::new(
                LeagueData::minimal_default(),
                StartupCondition::ValidExisting,
            );
            boot_to_menu(&mut s);
            for _ in 0..choice {
                s.step(Pad::DOWN);
                s.step(Pad::EMPTY);
            }
            s.step(Pad::A);
            match check {
                "season" => {
                    assert!(matches!(s.screen(), GameScreen::SeasonHub { .. }));
                    s.step(Pad::EMPTY);
                    s.step(Pad::SELECT); // simulate week 1
                    if let GameScreen::SeasonHub { results, .. } = s.screen() {
                        assert!(results[0].iter().all(Option::is_some));
                    }
                }
                "all_star" => {
                    assert!(matches!(
                        s.screen(),
                        GameScreen::Match { state, .. } if matches!(state.phase, MatchPhase::CoinToss { .. })
                    ));
                }
                "team_data" => {
                    assert!(matches!(s.screen(), GameScreen::TeamData { .. }));
                    s.step(Pad::EMPTY);
                    s.step(Pad::A); // toggle playbook view
                    assert!(matches!(
                        s.screen(),
                        GameScreen::TeamData {
                            show_playbook: true,
                            ..
                        }
                    ));
                }
                _ => unreachable!(),
            }
            let mut fb = FrameBuffer::new();
            s.render(&mut fb);
            assert!(fb.as_rgb24().iter().any(|&px| px != 0));
        }
    }

    #[test]
    fn mounted_chr_banks_affect_rendered_menu_and_match_frames() {
        let mut league_a = LeagueData::minimal_default();
        league_a.chr_banks = vec![0x00; 16 * 8192];
        let mut league_b = LeagueData::minimal_default();
        league_b.chr_banks = vec![0xFF; 16 * 8192];

        let mut sa = GameSession::new(league_a, StartupCondition::ValidExisting);
        let mut sb = GameSession::new(league_b, StartupCondition::ValidExisting);
        boot_to_menu(&mut sa);
        boot_to_menu(&mut sb);

        let mut fba = FrameBuffer::new();
        let mut fbb = FrameBuffer::new();
        sa.render(&mut fba);
        sb.render(&mut fbb);
        assert_ne!(
            fba.as_rgb24(),
            fbb.as_rgb24(),
            "mounted CHR bank changes must affect main menu rendering"
        );

        // Enter All-Star match (Coin Toss -> rendered with mounted CHR tiles)
        for _ in 0..2 {
            sa.step(Pad::DOWN);
            sa.step(Pad::EMPTY);
            sb.step(Pad::DOWN);
            sb.step(Pad::EMPTY);
        }
        sa.step(Pad::A);
        sb.step(Pad::A);
        sa.render(&mut fba);
        sb.render(&mut fbb);
        assert_ne!(
            fba.as_rgb24(),
            fbb.as_rgb24(),
            "mounted CHR bank changes must affect match rendering"
        );
    }

    #[test]
    fn recompute_standings_updates_when_completed_season_game_is_replayed() {
        let league = LeagueData::minimal_default();
        let mut results: Vec<Vec<Option<(u16, u16)>>> = league
            .schedule
            .iter()
            .map(|w| vec![None; w.len()])
            .collect();
        let game = league.schedule[0][0];
        results[0][0] = Some((21, 7));
        let st1 = recompute_standings(&league.schedule, &results, league.teams.len());
        assert_eq!(st1[usize::from(game.away)].wins, 1);
        assert_eq!(st1[usize::from(game.home)].losses, 1);

        // Replacing the same game's result flips W/L without double-counting
        results[0][0] = Some((10, 24));
        let st2 = recompute_standings(&league.schedule, &results, league.teams.len());
        assert_eq!(st2[usize::from(game.away)].wins, 0);
        assert_eq!(st2[usize::from(game.away)].losses, 1);
        assert_eq!(st2[usize::from(game.home)].wins, 1);
        assert_eq!(st2[usize::from(game.home)].losses, 0);
    }
}
