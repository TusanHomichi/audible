//! Deterministic 60 Hz 11-on-11 NES football match simulation and `256 x 240`
//! field / playbook / scoreboard rendering.
//!
//! Coordinates use real football yards:
//! - Horizontal `x`: `0.0..=120.0` (`0..10` left endzone, `10..110` 100-yard field,
//!   `110..120` right endzone).
//! - Vertical `y`: `0.0..=53.3` (sideline to sideline; center hash `26.65`).
//!
//! Away offense drives left-to-right (`+x`, scoring at `x >= 110.0`); Home
//! offense drives right-to-left (`-x`, scoring at `x <= 10.0`).

use std::sync::Arc;

use self::physics::next_rng;
use crate::audio::{AudioEvent, MusicTrack, SfxCue};
use crate::league::{KitPalette, LeagueData, PlayMenuEntry, TeamData};
use crate::pad::Pad;
use crate::rules::{MatchEvent, MatchRules, VanillaRules};
mod physics;
mod play;
mod render;

/// Playing field width in yards (10 yd left endzone + 100 yd field + 10 yd right endzone).
pub const FIELD_LEN_YDS: f32 = 120.0;
/// Field sideline-to-sideline width in yards.
pub const FIELD_WID_YDS: f32 = 53.3;
/// Left goal line (`10.0` yards from left endline).
pub const LEFT_GOAL_X: f32 = 10.0;
/// Right goal line (`110.0` yards from left endline).
pub const RIGHT_GOAL_X: f32 = 110.0;

/// Horizontal pixels per yard on the scrolling NES field (`8.0 px/yd` = 40 px per 5 yds, matching the 1:1 oracle).
const PX_PER_YARD_X: f32 = 8.0;
/// Top pixel row of the green turf below the 32px HUD + 16px stadium crowd strip.
const FIELD_TOP_PX: i32 = 48;
/// Height of the playable turf band in pixels (`48..224` -> `176 px`, with `224..240` black border).
const FIELD_HEIGHT_PX: i32 = 176;

/// Which side of the matchup holds possession or user control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TeamSide {
    /// Visiting team (drives left-to-right toward `x = 110`).
    Away,
    /// Home team (drives right-to-left toward `x = 10`).
    Home,
}

impl TeamSide {
    /// Returns the opposing side.
    #[must_use]
    pub const fn other(self) -> Self {
        match self {
            Self::Away => Self::Home,
            Self::Home => Self::Away,
        }
    }

    /// Forward direction along the field (`+1.0` for Away, `-1.0` for Home).
    #[must_use]
    pub const fn dir(self) -> f32 {
        match self {
            Self::Away => 1.0,
            Self::Home => -1.0,
        }
    }
}

/// Who controls the match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ControlMode {
    /// Player 1 controls the Away team against CPU Home (`MAN VS COM`).
    PlayerAway,
    /// Player 1 controls the Home team against CPU Away (`COM VS MAN`).
    PlayerHome,
    /// Two human players (`MAN VS MAN`).
    TwoPlayer,
    /// Human Away plays on-field vs Coach Home (`MAN VS COA`).
    PlayerVsCoach,
    /// Coach Away calls plays (CPU runs) vs CPU Home (`COA VS COM`).
    CoachAway,
    /// Both sides call plays while CPU executes (`COA VS COA`).
    CoachVsCoach,
    /// CPU vs CPU exhibition / watch mode (`COM VS COM`).
    CpuVsCpu,
}

impl ControlMode {
    /// Ordered 6-row Preseason sub-menu modes matching the retail cartridge.
    pub const PRESEASON_MODES: [Self; 6] = [
        Self::PlayerAway,
        Self::TwoPlayer,
        Self::PlayerVsCoach,
        Self::CoachAway,
        Self::CoachVsCoach,
        Self::CpuVsCpu,
    ];

    /// Cycles to the next selectable Preseason control mode.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::PlayerAway => Self::TwoPlayer,
            Self::TwoPlayer => Self::PlayerVsCoach,
            Self::PlayerVsCoach => Self::CoachAway,
            Self::CoachAway => Self::CoachVsCoach,
            Self::CoachVsCoach => Self::CpuVsCpu,
            Self::CpuVsCpu | Self::PlayerHome => Self::PlayerAway,
        }
    }

    /// Returns whether `side` reads Player 2's controller instead of Player 1's.
    #[must_use]
    pub const fn uses_p2(self, side: TeamSide) -> bool {
        matches!(
            (self, side),
            (
                Self::TwoPlayer | Self::PlayerVsCoach | Self::CoachVsCoach,
                TeamSide::Home
            )
        )
    }

    /// Short display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::PlayerAway => "MAN VS COM",
            Self::PlayerHome => "COM VS MAN",
            Self::TwoPlayer => "MAN VS MAN",
            Self::PlayerVsCoach => "MAN VS COA",
            Self::CoachAway => "COA VS COM",
            Self::CoachVsCoach => "COA VS COA",
            Self::CpuVsCpu => "COM VS COM",
        }
    }

    /// Coin-toss tag (`"(MAN)"`, `"(COA)"`, or `"(COM)"`) for `side`.
    #[must_use]
    pub const fn side_tag(self, side: TeamSide) -> &'static str {
        match (self, side) {
            (Self::PlayerAway | Self::PlayerVsCoach, TeamSide::Away)
            | (Self::PlayerHome, TeamSide::Home)
            | (Self::TwoPlayer, _) => "(MAN)",
            (Self::CoachAway, TeamSide::Away)
            | (Self::PlayerVsCoach, TeamSide::Home)
            | (Self::CoachVsCoach, _) => "(COA)",
            _ => "(COM)",
        }
    }

    /// Returns whether a human player directly controls on-field players for `side`.
    #[must_use]
    pub const fn is_human(self, side: TeamSide) -> bool {
        matches!(
            (self, side),
            (Self::PlayerAway | Self::PlayerVsCoach, TeamSide::Away)
                | (Self::PlayerHome, TeamSide::Home)
                | (Self::TwoPlayer, _)
        )
    }

    /// Returns whether a human user calls plays for `side` (includes Coach modes).
    #[must_use]
    pub const fn calls_plays(self, side: TeamSide) -> bool {
        self.is_human(side)
            || matches!(
                (self, side),
                (Self::CoachAway | Self::CoachVsCoach, TeamSide::Away)
                    | (Self::PlayerVsCoach | Self::CoachVsCoach, TeamSide::Home)
            )
    }
}

/// Per-team box score statistics accumulated during a match.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TeamStats {
    /// Total score.
    pub score: u16,
    /// Quarter-by-quarter points (`Q1..Q4`, index 4 = OT).
    pub quarter_points: [u16; 5],
    /// Net rushing yards.
    pub rush_yards: i32,
    /// Net passing yards.
    pub pass_yards: i32,
    /// First downs earned.
    pub first_downs: u16,
    /// Turnovers committed (interceptions + lost fumbles).
    pub turnovers: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActorRole {
    Qb,
    Rb1,
    Rb2,
    Wr1,
    Wr2,
    Te,
    Ol,
    Dl,
    Lb,
    Db,
}

/// Screen-space descriptor for one on-field actor used by the 2C02 OAM renderer.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ActorRenderInfo {
    pub side: TeamSide,
    pub px: i32,
    pub py: i32,
    pub facing_right: bool,
    pub anim_tick: u8,
    pub diving: bool,
    pub is_controlled: bool,
    pub is_target: bool,
}

#[derive(Debug, Clone, Copy)]
struct FieldActor {
    side: TeamSide,
    roster_slot: usize,
    role: ActorRole,
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    max_speed: f32,
    power: u8,
    hit_power: u8,
    skill: u8,
    facing_right: bool,
    anim_tick: u8,
    dive_timer: u8,
    stun_timer: u8,
    route_kind: u8,
}

#[derive(Debug, Clone, Copy)]
struct BallState {
    x: f32,
    y: f32,
    z: f32,
    vx: f32,
    vy: f32,
    vz: f32,
    carrier: Option<usize>,
    in_flight: bool,
    target_actor: Option<usize>,
    is_kick: bool,
}

/// Next phase scheduled once a [`MatchPhase::Banner`] expires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostBannerAction {
    /// Return to playbook selection.
    PlayCall,
    /// Proceed to kickoff meter.
    Kickoff {
        /// Side kicking off.
        kicking_side: TeamSide,
    },
    /// Attempt extra point kick after touchdown.
    ExtraPoint {
        /// Side attempting the PAT.
        offense: TeamSide,
    },
    /// Begin second half with kickoff.
    HalftimeThenKickoff {
        /// Side kicking off the second half.
        kicking_side: TeamSide,
    },
    /// Display final box score.
    FinalScore,
}

/// High-level phase of an active football match.
#[derive(Debug, Clone, PartialEq)]
pub enum MatchPhase {
    /// Opening coin toss banner.
    CoinToss {
        /// Remaining frames before kickoff.
        timer: u16,
    },
    /// Oscillating kickoff power meter.
    KickoffMeter {
        /// Which side kicks off.
        kicking_side: TeamSide,
        /// Power bar position (`0..=100`).
        meter: u8,
        /// Direction (`true` = rising).
        rising: bool,
        /// Auto-kick timer for CPU.
        cpu_timer: u8,
    },
    /// Ball in flight on kickoff before live return.
    KickoffReturn {
        /// Receiving team returning the kick.
        offense: TeamSide,
        /// Play frame counter.
        ticks: u16,
    },
    /// 2x4 classic playbook selection screen (4 Run + 4 Pass + Special Teams).
    PlayCall {
        /// Team on offense.
        offense: TeamSide,
        /// Highlighted offensive slot (`0..=9`: `0..=3` Run, `4..=7` Pass, `8` Punt, `9` Field Goal).
        cursor: u8,
        /// CPU auto-selection countdown when offense is CPU-controlled.
        cpu_timer: u8,
        /// Selected defensive counter (`0..=7`).
        defense_call: u8,
        /// Whether the offensive side has locked in its play call.
        offense_ready: bool,
        /// Whether the defensive side has locked in its play call.
        defense_ready: bool,
    },
    /// All 22 players lined up at LOS waiting for the snap (`A` to hike).
    PreSnap {
        /// Team on offense.
        offense: TeamSide,
        /// Playbook slot (`0..=7`).
        play_slot: u8,
        /// Whether the defense guessed the exact play.
        play_guessed: bool,
        /// Pre-snap frame counter.
        ticks: u16,
    },
    /// Live 11-on-11 play execution.
    LivePlay {
        /// Team on offense.
        offense: TeamSide,
        /// Playbook slot (`0..=7`).
        play_slot: u8,
        /// Whether this is a pass play.
        is_pass: bool,
        /// Whether defense guessed the exact play.
        play_guessed: bool,
        /// Frame counter since snap.
        ticks: u16,
        /// Whether a forward pass has already been thrown.
        pass_thrown: bool,
        /// Whether a forward pass was caught.
        pass_caught: bool,
    },
    /// Field goal / extra point / punt meter.
    KickMeter {
        /// Team kicking.
        offense: TeamSide,
        /// `true` for Field Goal / Extra Point, `false` for Punt.
        is_fg: bool,
        /// `true` for 1-point Extra Point after Touchdown.
        is_pat: bool,
        /// Oscillating meter (`0..=100`, `50` = dead center).
        meter: u8,
        /// Direction (`true` = rising).
        rising: bool,
        /// CPU kick countdown.
        cpu_timer: u8,
    },
    /// Ball sailing toward uprights or downfield on Punt / FG / PAT.
    KickFlight {
        /// Team kicking.
        offense: TeamSide,
        /// `true` for FG/PAT, `false` for Punt.
        is_fg: bool,
        /// `true` for PAT.
        is_pat: bool,
        /// Whether a FG/PAT kick will be good.
        good: bool,
        /// Remaining flight frames.
        timer: u16,
    },
    /// Play outcome / touchdown / turnover / halftime banner.
    Banner {
        /// Primary headline (e.g. `"TOUCHDOWN!"`).
        title: String,
        /// Secondary detail line (e.g. `"GAIN OF 14 YDS"`).
        detail: String,
        /// Remaining display frames.
        timer: u16,
        /// Next phase after the banner expires.
        next: PostBannerAction,
    },
    /// Match finished; shows final box score.
    FinalScore,
}

/// Complete deterministic 60 Hz football match state.
#[derive(Debug, Clone)]
pub struct MatchState {
    /// Visiting team snapshot.
    pub away: TeamData,
    /// Home team snapshot.
    pub home: TeamData,
    /// Visiting team's 8 playbook entries.
    pub away_plays: [PlayMenuEntry; 8],
    /// Home team's 8 playbook entries.
    pub home_plays: [PlayMenuEntry; 8],
    /// Player control mode.
    pub control: ControlMode,
    /// Current quarter (`1..=4`, `5` = OT).
    pub quarter: u8,
    /// Remaining quarter clock in seconds.
    pub clock_seconds: u16,
    /// Sub-second frame accumulator (`0..clock_rate`).
    clock_subticks: u8,
    /// Frames per game-clock second (from [`LeagueData::clock_rate`], e.g. `16`).
    clock_rate: u8,
    /// Quarter duration in seconds.
    quarter_duration: u16,
    /// Team currently on offense.
    pub possession: TeamSide,
    /// Side that kicked off the 1st half (receives 2nd half kickoff).
    first_half_kicker: TeamSide,
    /// Current down (`1..=4`).
    pub down: u8,
    /// Line of scrimmage in field yards (`10.0..=110.0`).
    pub los_x: f32,
    /// First down line in field yards (`10.0..=110.0`).
    pub first_down_x: f32,
    /// Away team statistics.
    pub away_stats: TeamStats,
    /// Home team statistics.
    pub home_stats: TeamStats,
    /// Active match phase.
    pub phase: MatchPhase,
    /// Pause toggle (`Start` during gameplay).
    pub paused: bool,
    /// Camera left-edge in field yards (`0.0..=FIELD_LEN_YDS - visible`).
    camera_x: f32,
    /// All 22 on-field actors (indices `0..11` offense, `11..22` defense).
    actors: Vec<FieldActor>,
    /// Football position and flight physics.
    ball: BallState,
    /// Index into `actors` (`0..11`) of the human-controlled offensive actor.
    user_actor: usize,
    /// Index into `actors` (`11..22`) of the human-controlled defensive actor.
    defense_user_actor: usize,
    /// Index into `actors` of the currently selected pass receiver (`1..=5`).
    pass_target: usize,
    /// Deterministic PRNG state.
    rng: u64,
    /// Previous held Player 1 pad for edge detection inside the match.
    prev_pad: Pad,
    /// Previous held Player 2 pad for edge detection inside the match.
    prev_pad_p2: Pad,
    /// Monotonic match frame counter.
    frame: u64,
    /// Deterministic gameplay formula and rule-table seam (defaults to [`VanillaRules`]).
    rules: Arc<dyn MatchRules>,
    /// Match lifecycle events emitted since the last drain.
    events: Vec<MatchEvent>,
    /// Non-intrusive mod banner HUD overlay (`title`, `detail`, remaining unpaused ticks).
    mod_banner: Option<(String, String, u16)>,
}

impl MatchState {
    /// Creates a new football match from `league` between `away` and `home`
    /// using [`VanillaRules`].
    #[must_use]
    pub fn new(
        league: &LeagueData,
        away: TeamData,
        home: TeamData,
        control: ControlMode,
        seed: u64,
    ) -> Self {
        Self::with_rules(league, away, home, control, seed, Arc::new(VanillaRules))
    }

    /// Creates a new football match with a custom deterministic [`MatchRules`]
    /// implementation (for example compiled `kit-expr` pack overrides).
    #[must_use]
    pub fn with_rules(
        league: &LeagueData,
        away: TeamData,
        home: TeamData,
        control: ControlMode,
        seed: u64,
        rules: Arc<dyn MatchRules>,
    ) -> Self {
        let away_id = usize::from(away.id);
        let home_id = usize::from(home.id);
        let away_plays = core::array::from_fn(|s| league.team_play(away_id, s));
        let home_plays = core::array::from_fn(|s| league.team_play(home_id, s));
        let mut rng = seed ^ 0xA0D1_B1E0_2026_0001;
        let first_kicker = if next_rng(&mut rng).is_multiple_of(2) {
            TeamSide::Home
        } else {
            TeamSide::Away
        };
        let mut m = Self {
            away,
            home,
            away_plays,
            home_plays,
            control,
            quarter: 1,
            clock_seconds: league.quarter_seconds.max(60),
            clock_subticks: 0,
            clock_rate: league.clock_rate.max(1),
            quarter_duration: league.quarter_seconds.max(60),
            possession: first_kicker.other(),
            first_half_kicker: first_kicker,
            down: 1,
            los_x: 35.0,
            first_down_x: 45.0,
            away_stats: TeamStats::default(),
            home_stats: TeamStats::default(),
            phase: MatchPhase::CoinToss { timer: 90 },
            paused: false,
            camera_x: 38.0,
            actors: Vec::with_capacity(22),
            ball: BallState {
                x: 60.0,
                y: FIELD_WID_YDS * 0.5,
                z: 0.0,
                vx: 0.0,
                vy: 0.0,
                vz: 0.0,
                carrier: None,
                in_flight: false,
                target_actor: None,
                is_kick: false,
            },
            user_actor: 0,
            defense_user_actor: 15,
            pass_target: 3,
            rng,
            prev_pad: Pad::EMPTY,
            prev_pad_p2: Pad::EMPTY,
            frame: 0,
            rules,
            events: Vec::new(),
            mod_banner: None,
        };
        m.spawn_kickoff_formation(first_kicker);
        m
    }

    /// Drains all deterministic [`MatchEvent`]s emitted since the last drain.
    pub fn drain_match_events(&mut self) -> Vec<MatchEvent> {
        core::mem::take(&mut self.events)
    }

    /// Awards host/mod-granted bonus points to `side` in the current quarter.
    ///
    /// Returns `false` without mutating scores once the match has reached
    /// [`MatchPhase::FinalScore`].
    pub fn award_bonus_points(&mut self, side: TeamSide, points: u16) -> bool {
        if self.is_finished() {
            return false;
        }
        if points == 0 {
            return true;
        }
        let q = usize::from(self.quarter.saturating_sub(1)).min(4);
        let stats = self.stats_mut(side);
        stats.score = stats.score.saturating_add(points);
        stats.quarter_points[q] = stats.quarter_points[q].saturating_add(points);
        true
    }

    /// Displays a non-intrusive mod banner HUD overlay without altering
    /// [`Self::phase`], pause handling, play selections, or RNG state.
    pub fn show_mod_banner(&mut self, title: &str, detail: &str, ticks: u16) -> bool {
        self.mod_banner = Some((title.to_owned(), detail.to_owned(), ticks.max(1)));
        true
    }

    /// Returns the active non-intrusive mod banner overlay `(title, detail, remaining_ticks)`, if any.
    #[must_use]
    pub fn mod_banner(&self) -> Option<(&str, &str, u16)> {
        self.mod_banner
            .as_ref()
            .map(|(title, detail, ticks)| (title.as_str(), detail.as_str(), *ticks))
    }

    /// Returns whether the match has reached [`MatchPhase::FinalScore`].
    #[must_use]
    pub const fn is_finished(&self) -> bool {
        matches!(self.phase, MatchPhase::FinalScore)
    }

    /// Returns `(away_score, home_score)`.
    #[must_use]
    pub const fn scores(&self) -> (u16, u16) {
        (self.away_stats.score, self.home_stats.score)
    }

    /// Returns the team data for `side`.
    #[must_use]
    pub const fn team(&self, side: TeamSide) -> &TeamData {
        match side {
            TeamSide::Away => &self.away,
            TeamSide::Home => &self.home,
        }
    }

    pub(super) fn stats_mut(&mut self, side: TeamSide) -> &mut TeamStats {
        match side {
            TeamSide::Away => &mut self.away_stats,
            TeamSide::Home => &mut self.home_stats,
        }
    }

    pub(super) fn kit(&self, side: TeamSide) -> KitPalette {
        match side {
            TeamSide::Away => self.away.uniform.away,
            TeamSide::Home => self.home.uniform.home,
        }
    }

    pub(crate) fn play_for(&self, side: TeamSide, slot: u8) -> &PlayMenuEntry {
        let idx = usize::from(slot % 8);
        match side {
            TeamSide::Away => &self.away_plays[idx],
            TeamSide::Home => &self.home_plays[idx],
        }
    }

    /// Current horizontal camera left-edge in field yards.
    pub(crate) const fn camera_x_yards(&self) -> f32 {
        self.camera_x
    }

    /// Current screen-space `(x, y)` of the football when airborne or on a tee.
    pub(crate) fn ball_screen_pos(&self) -> Option<(i32, i32)> {
        if self.ball.in_flight || self.ball.carrier.is_none() {
            let bx = self.yard_to_px_x(self.ball.x);
            let by = Self::yard_to_px_y(self.ball.y) - (self.ball.z * 5.0).round() as i32;
            Some((bx, by))
        } else {
            None
        }
    }

    /// Y-sorted screen-space actor descriptors for 8×16 2C02 OAM rendering.
    pub(crate) fn actor_render_list(&self) -> Vec<ActorRenderInfo> {
        let mut order: Vec<usize> = (0..self.actors.len()).collect();
        order.sort_by(|&a, &b| self.actors[a].y.total_cmp(&self.actors[b].y));
        let passing = matches!(
            self.phase,
            MatchPhase::LivePlay {
                is_pass: true,
                pass_thrown: false,
                ..
            }
        );
        order
            .into_iter()
            .map(|idx| {
                let a = self.actors[idx];
                ActorRenderInfo {
                    side: a.side,
                    px: self.yard_to_px_x(a.x),
                    py: Self::yard_to_px_y(a.y),
                    facing_right: a.facing_right,
                    anim_tick: a.anim_tick,
                    diving: a.dive_timer > 0,
                    is_controlled: self.is_controlled_actor(idx, a.side),
                    is_target: passing && idx == self.pass_target,
                }
            })
            .collect()
    }

    pub(super) const fn is_controlled_actor(&self, idx: usize, side: TeamSide) -> bool {
        if !self.control.is_human(side) {
            return false;
        }
        if idx < 11 {
            idx == self.user_actor
        } else {
            idx == self.defense_user_actor
        }
    }

    pub(super) const fn side_input(
        &self,
        side: TeamSide,
        p1: Pad,
        p1_pressed: Pad,
        p2: Pad,
        p2_pressed: Pad,
    ) -> (Pad, Pad) {
        if self.control.uses_p2(side) {
            (p2, p2_pressed)
        } else {
            (p1, p1_pressed)
        }
    }

    /// Advances the match by one 60 Hz frame with Player 1 input `pad`,
    /// appending any triggered audio cues.
    pub fn step(&mut self, pad: Pad, audio: &mut Vec<AudioEvent>) {
        self.step_two_player(pad, Pad::EMPTY, audio);
    }

    /// Advances the match by one 60 Hz frame with independent Player 1 and
    /// Player 2 inputs, appending any triggered audio cues.
    pub fn step_two_player(&mut self, p1: Pad, p2: Pad, audio: &mut Vec<AudioEvent>) {
        let p1_pressed = p1 & !self.prev_pad;
        self.prev_pad = p1;
        let p2_pressed = p2 & !self.prev_pad_p2;
        self.prev_pad_p2 = p2;
        let any_pressed = p1_pressed | p2_pressed;
        self.frame = self.frame.wrapping_add(1);

        if matches!(self.phase, MatchPhase::FinalScore) {
            return;
        }
        if any_pressed.contains(Pad::START)
            && !matches!(
                self.phase,
                MatchPhase::CoinToss { .. } | MatchPhase::Banner { .. }
            )
        {
            self.paused = !self.paused;
            audio.push(AudioEvent::PlaySfx(SfxCue::CursorMove));
            return;
        }
        if self.paused {
            return;
        }
        if let Some((_, _, ref mut ticks)) = self.mod_banner {
            if *ticks <= 1 {
                self.mod_banner = None;
            } else {
                *ticks -= 1;
            }
        }

        let phase = self.phase.clone();
        match phase {
            MatchPhase::CoinToss { timer } => {
                if timer == 90 {
                    audio.push(AudioEvent::PlayMusic(MusicTrack::Menu));
                }
                if timer <= 1 || any_pressed.intersects(Pad::A | Pad::START) {
                    let kicking_side = self.first_half_kicker;
                    self.start_kickoff_meter(kicking_side, audio);
                } else {
                    self.phase = MatchPhase::CoinToss { timer: timer - 1 };
                }
            }
            MatchPhase::KickoffMeter {
                kicking_side,
                mut meter,
                mut rising,
                mut cpu_timer,
            } => {
                if rising {
                    meter = meter.saturating_add(4);
                    if meter >= 100 {
                        meter = 100;
                        rising = false;
                    }
                } else {
                    meter = meter.saturating_sub(4);
                    if meter == 0 {
                        rising = true;
                    }
                }
                let (_, kick_pressed) =
                    self.side_input(kicking_side, p1, p1_pressed, p2, p2_pressed);
                let human_kick =
                    self.control.is_human(kicking_side) && kick_pressed.contains(Pad::A);
                let cpu_kick = !self.control.is_human(kicking_side) && cpu_timer == 0;
                cpu_timer = cpu_timer.saturating_sub(1);
                if human_kick || cpu_kick {
                    self.launch_kickoff(kicking_side, meter, audio);
                } else {
                    self.phase = MatchPhase::KickoffMeter {
                        kicking_side,
                        meter,
                        rising,
                        cpu_timer,
                    };
                }
            }
            MatchPhase::KickoffReturn { offense, ticks } => {
                self.step_kickoff_return(offense, ticks, p1, p1_pressed, p2, p2_pressed, audio);
            }
            MatchPhase::PlayCall {
                offense,
                cursor,
                cpu_timer,
                defense_call,
                offense_ready,
                defense_ready,
            } => {
                self.step_play_call(
                    offense,
                    cursor,
                    cpu_timer,
                    defense_call,
                    offense_ready,
                    defense_ready,
                    p1,
                    p1_pressed,
                    p2,
                    p2_pressed,
                    audio,
                );
            }
            MatchPhase::PreSnap {
                offense,
                play_slot,
                play_guessed,
                ticks,
            } => {
                let (_, off_pressed) = self.side_input(offense, p1, p1_pressed, p2, p2_pressed);
                let snap = if self.control.is_human(offense) {
                    off_pressed.contains(Pad::A) || ticks >= 180
                } else {
                    ticks >= 48
                };
                if snap {
                    self.snap_ball(offense, play_slot, play_guessed, audio);
                } else {
                    self.phase = MatchPhase::PreSnap {
                        offense,
                        play_slot,
                        play_guessed,
                        ticks: ticks + 1,
                    };
                }
            }
            MatchPhase::LivePlay {
                offense,
                play_slot,
                is_pass,
                play_guessed,
                ticks,
                pass_thrown,
                pass_caught,
            } => {
                self.step_live_play(
                    offense,
                    play_slot,
                    is_pass,
                    play_guessed,
                    ticks,
                    pass_thrown,
                    pass_caught,
                    p1,
                    p1_pressed,
                    p2,
                    p2_pressed,
                    audio,
                );
            }
            MatchPhase::KickMeter {
                offense,
                is_fg,
                is_pat,
                mut meter,
                mut rising,
                mut cpu_timer,
            } => {
                if rising {
                    meter = meter.saturating_add(4);
                    if meter >= 100 {
                        meter = 100;
                        rising = false;
                    }
                } else {
                    meter = meter.saturating_sub(4);
                    if meter == 0 {
                        rising = true;
                    }
                }
                let (_, off_pressed) = self.side_input(offense, p1, p1_pressed, p2, p2_pressed);
                let kick_now = if self.control.is_human(offense) {
                    off_pressed.contains(Pad::A)
                } else if cpu_timer == 0 {
                    let kicker = self.team(offense).player(if is_fg { 28 } else { 29 });
                    let sweet_band = if is_pat {
                        18
                    } else {
                        10 + i32::from(100u8.saturating_sub(kicker.kicking_ability) / 6)
                    };
                    (i32::from(meter) - 50).abs() <= sweet_band
                } else {
                    false
                };
                cpu_timer = cpu_timer.saturating_sub(1);
                if kick_now {
                    self.launch_special_kick(offense, is_fg, is_pat, meter, audio);
                } else {
                    self.phase = MatchPhase::KickMeter {
                        offense,
                        is_fg,
                        is_pat,
                        meter,
                        rising,
                        cpu_timer,
                    };
                }
            }
            MatchPhase::KickFlight {
                offense,
                is_fg,
                is_pat,
                good,
                timer,
            } => {
                self.ball.x = (self.ball.x + self.ball.vx).clamp(0.0, FIELD_LEN_YDS);
                self.ball.y = (self.ball.y + self.ball.vy).clamp(1.0, FIELD_WID_YDS - 1.0);
                self.ball.z = (self.ball.z + self.ball.vz).max(0.0);
                self.ball.vz -= 0.045;
                self.track_camera(self.ball.x);
                if timer <= 1 {
                    self.resolve_special_kick(offense, is_fg, is_pat, good, audio);
                } else {
                    self.phase = MatchPhase::KickFlight {
                        offense,
                        is_fg,
                        is_pat,
                        good,
                        timer: timer - 1,
                    };
                }
            }
            MatchPhase::Banner {
                title,
                detail,
                timer,
                next,
            } => {
                if timer <= 1 || (timer < 85 && any_pressed.intersects(Pad::A | Pad::START)) {
                    self.finish_banner(next, audio);
                } else {
                    self.phase = MatchPhase::Banner {
                        title,
                        detail,
                        timer: timer - 1,
                        next,
                    };
                }
            }
            MatchPhase::FinalScore => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::league::LeagueData;

    #[test]
    fn pass_coverage_tracks_receivers_and_qb_scramble_blocks_illegal_pass() {
        let league = LeagueData::minimal_default();
        let mut m = MatchState::new(
            &league,
            league.teams[0].clone(),
            league.teams[1].clone(),
            ControlMode::PlayerAway,
            42,
        );
        let mut audio = Vec::new();
        m.los_x = LEFT_GOAL_X + 30.0;
        m.first_down_x = m.los_x + 10.0;
        m.spawn_scrimmage_formation(TeamSide::Away, 4); // Pass slot
        m.snap_ball(TeamSide::Away, 4, false, &mut audio);

        let cb1_start_x = m.actors[18].x;
        // Step 60 frames while QB stays in pocket: CB1 should hold cushion then drop
        // downfield mirroring WR1 rather than abandoning coverage to rush the QB.
        for _ in 0..60 {
            m.step(Pad::EMPTY, &mut audio);
        }
        assert!(
            m.actors[18].x > cb1_start_x,
            "CB1 should drop downfield covering WR1 (start={cb1_start_x}, now={})",
            m.actors[18].x
        );
        assert!(
            (m.actors[18].y - m.actors[3].y).abs() < 4.0,
            "CB1 should shadow WR1's vertical lane (cb1_y={}, wr1_y={})",
            m.actors[18].y,
            m.actors[3].y
        );

        // Move QB past LOS and press A: must NOT throw an illegal forward pass
        m.actors[0].x = m.los_x + 3.0;
        m.step(Pad::A, &mut audio);
        assert!(
            !m.ball.in_flight,
            "QB past LOS must scramble instead of throwing illegal forward pass"
        );
    }

    #[test]
    fn qb_tackled_behind_los_on_pass_play_records_sack() {
        let league = LeagueData::minimal_default();
        let mut m = MatchState::new(
            &league,
            league.teams[0].clone(),
            league.teams[1].clone(),
            ControlMode::PlayerAway,
            7,
        );
        let mut audio = Vec::new();
        m.los_x = LEFT_GOAL_X + 35.0;
        m.first_down_x = m.los_x + 10.0;
        m.spawn_scrimmage_formation(TeamSide::Away, 4);
        m.snap_ball(TeamSide::Away, 4, false, &mut audio);

        // Put a high-hit-power defender directly on top of QB behind LOS
        m.actors[0].x = m.los_x - 5.0;
        m.actors[0].power = 6;
        m.actors[11].x = m.actors[0].x;
        m.actors[11].y = m.actors[0].y;
        m.actors[11].hit_power = 99;
        for _ in 0..8 {
            m.step(Pad::EMPTY, &mut audio);
            if matches!(m.phase, MatchPhase::Banner { .. }) {
                break;
            }
        }
        match &m.phase {
            MatchPhase::Banner { title, .. } => {
                assert!(
                    title.starts_with("SACK!"),
                    "expected SACK banner, got {title}"
                );
            }
            other => panic!("expected SACK banner, got {other:?}"),
        }
    }

    #[test]
    fn cpu_qb_stays_in_pocket_and_throws_pass_while_human_b_cycles_without_diving() {
        let league = LeagueData::minimal_default();
        // S4: CPU QB drops back in pocket and actually throws forward pass
        let mut cpu = MatchState::new(
            &league,
            league.teams[0].clone(),
            league.teams[1].clone(),
            ControlMode::CpuVsCpu,
            99,
        );
        let mut audio = Vec::new();
        cpu.los_x = LEFT_GOAL_X + 30.0;
        cpu.first_down_x = cpu.los_x + 10.0;
        cpu.spawn_scrimmage_formation(TeamSide::Away, 4);
        cpu.snap_ball(TeamSide::Away, 4, false, &mut audio);

        let mut threw = false;
        for _ in 0..80 {
            cpu.step(Pad::EMPTY, &mut audio);
            if cpu.ball.in_flight && !cpu.ball.is_kick {
                threw = true;
                break;
            }
        }
        assert!(threw, "CPU QB must stay in pocket and throw on pass plays");

        // S6: Human pressing B while behind LOS cycles receiver without starting QB dive
        let mut human = MatchState::new(
            &league,
            league.teams[0].clone(),
            league.teams[1].clone(),
            ControlMode::PlayerAway,
            11,
        );
        human.los_x = LEFT_GOAL_X + 30.0;
        human.first_down_x = human.los_x + 10.0;
        human.spawn_scrimmage_formation(TeamSide::Away, 4);
        human.snap_ball(TeamSide::Away, 4, false, &mut audio);
        let before_target = human.pass_target;
        human.step(Pad::B, &mut audio);
        assert_ne!(human.pass_target, before_target, "B must cycle receiver");
        assert_eq!(
            human.actors[0].dive_timer, 0,
            "B must not trigger a QB dive while behind the LOS"
        );
    }

    #[test]
    fn cpu_fg_and_pat_hit_sweet_spot_clock_uses_clock_rate_and_q1_preserves_kickoff() {
        let mut league = LeagueData::minimal_default();
        league.clock_rate = 16;
        let mut m = MatchState::new(
            &league,
            league.teams[0].clone(),
            league.teams[1].clone(),
            ControlMode::CpuVsCpu,
            5,
        );
        let mut audio = Vec::new();

        // S7: clock ticks at league.clock_rate (16 frames/sec), not hardcoded 60
        let start_secs = m.clock_seconds;
        for _ in 0..16 {
            m.advance_game_clock(&mut audio);
        }
        assert_eq!(m.clock_seconds, start_secs - 1);

        // S5: CPU PAT from 3-yard line succeeds cleanly
        m.finish_banner(
            PostBannerAction::ExtraPoint {
                offense: TeamSide::Away,
            },
            &mut audio,
        );
        let mut pat_good = None;
        for _ in 0..120 {
            m.step(Pad::EMPTY, &mut audio);
            if let MatchPhase::KickFlight {
                is_pat: true, good, ..
            } = m.phase
            {
                pat_good = Some(good);
                break;
            }
        }
        assert_eq!(
            pat_good,
            Some(true),
            "CPU PAT should release in sweet spot and succeed"
        );

        // S8: Q1 expiration during pending Kickoff preserves Kickoff across END OF QUARTER
        m.quarter = 1;
        m.clock_seconds = 0;
        m.finish_banner(
            PostBannerAction::Kickoff {
                kicking_side: TeamSide::Away,
            },
            &mut audio,
        );
        match &m.phase {
            MatchPhase::Banner { title, next, .. } => {
                assert_eq!(title, "END OF QUARTER");
                assert_eq!(
                    *next,
                    PostBannerAction::Kickoff {
                        kicking_side: TeamSide::Away
                    }
                );
            }
            other => panic!("expected END OF QUARTER banner preserving Kickoff, got {other:?}"),
        }
    }

    #[test]
    fn two_player_and_coach_modes_separate_pads_actors_and_defensive_play_calling() {
        let league = LeagueData::minimal_default();
        let away = league.teams[0].clone();
        let home = league.teams[1].clone();

        // 1. TwoPlayer play-calling waits for BOTH P1 (offense) and P2 (defense) independently.
        let mut m = MatchState::new(
            &league,
            away.clone(),
            home.clone(),
            ControlMode::TwoPlayer,
            7,
        );
        let mut audio = Vec::new();
        m.enter_play_call(TeamSide::Away, &mut audio);

        // P1 selects Run slot 2 (`RIGHT + A`); match must stay in PlayCall until P2 confirms!
        m.step_two_player(Pad::RIGHT | Pad::A, Pad::EMPTY, &mut audio);
        assert!(
            matches!(
                m.phase,
                MatchPhase::PlayCall {
                    cursor: 2,
                    offense_ready: true,
                    defense_ready: false,
                    ..
                }
            ),
            "offense lock must wait for human P2 defense lock, got {:?}",
            m.phase
        );
        // P2 selects exact counter slot 2 (`RIGHT + A`) -> transitions to PreSnap with play_guessed = true!
        m.step_two_player(Pad::EMPTY, Pad::RIGHT | Pad::A, &mut audio);
        assert!(
            matches!(
                m.phase,
                MatchPhase::PreSnap {
                    play_slot: 2,
                    play_guessed: true,
                    ..
                }
            ),
            "matching P2 defense call must set play_guessed=true, got {:?}",
            m.phase
        );

        // 2. Snap ball: P1 moves carrier UP, P2 moves defender DOWN independently without clobbering actors!
        m.step_two_player(Pad::A, Pad::EMPTY, &mut audio);
        assert!(matches!(m.phase, MatchPhase::LivePlay { .. }));
        let carrier_idx = m.ball.carrier.expect("run carrier");
        let off_y0 = m.actors[carrier_idx].y;
        let def_idx = m.defense_user_actor;
        let def_y0 = m.actors[def_idx].y;
        for _ in 0..5 {
            m.step_two_player(Pad::UP, Pad::DOWN, &mut audio);
        }
        assert!(
            m.actors[carrier_idx].y < off_y0,
            "P1 UP must move offensive carrier upward"
        );
        assert!(
            m.actors[def_idx].y > def_y0,
            "P2 DOWN must move defensive actor downward independently"
        );
        assert!(m.user_actor < 11 && (11..22).contains(&m.defense_user_actor));

        // 3. PlayerVsCoach & CoachVsCoach also require P2 defensive confirmation before PreSnap.
        for mode in [ControlMode::PlayerVsCoach, ControlMode::CoachVsCoach] {
            let mut cm = MatchState::new(&league, away.clone(), home.clone(), mode, 9);
            cm.enter_play_call(TeamSide::Away, &mut audio);
            cm.step_two_player(Pad::LEFT | Pad::A, Pad::EMPTY, &mut audio);
            assert!(matches!(
                cm.phase,
                MatchPhase::PlayCall {
                    offense_ready: true,
                    defense_ready: false,
                    ..
                }
            ));
            cm.step_two_player(Pad::EMPTY, Pad::LEFT | Pad::A, &mut audio);
            assert!(matches!(
                cm.phase,
                MatchPhase::PreSnap {
                    play_slot: 0,
                    play_guessed: true,
                    ..
                }
            ));
        }
    }
}
