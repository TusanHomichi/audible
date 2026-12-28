//! Dependency-free gameplay rule and match-event seams for `audible-core`.
//!
//! Unoverridden matches use [`VanillaRules`], preserving bit-for-bit identical
//! compiled Rust defaults. Adopting hosts (such as `audible-client`) can supply
//! a `kit-expr`-backed [`MatchRules`] implementation mounted from `rules/*.json`
//! packs while keeping `audible-core` completely free of external dependencies.

use std::fmt;

use crate::field::TeamSide;

/// Type of scoring event during a match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScoreKind {
    /// Touchdown (vanilla: 6 points).
    Touchdown,
    /// Field goal (vanilla: 3 points).
    FieldGoal,
    /// Extra point after touchdown (vanilla: 1 point).
    ExtraPoint,
    /// Defensive safety (vanilla: 2 points).
    Safety,
}

impl ScoreKind {
    /// Canonical lowercase identifier passed to `kit-expr` formula slots.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Touchdown => "touchdown",
            Self::FieldGoal => "field_goal",
            Self::ExtraPoint => "extra_point",
            Self::Safety => "safety",
        }
    }
}

/// Decision returned by a CPU offensive play-calling rule table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CpuPlayChoice {
    /// Defer to the compiled Rust vanilla CPU play-calling logic.
    Default,
    /// Force a run play (`slot 0..=3`).
    Run,
    /// Force a pass play (`slot 4..=7`).
    Pass,
    /// Force a punt (`slot 8`).
    Punt,
    /// Force a field goal (`slot 9`).
    FieldGoal,
}

/// Deterministic match lifecycle events emitted by [`crate::MatchState`] for
/// host hooks (`kit-runtime`) and event scripts (`kit-script`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchEvent {
    /// Play call locked in and formations lined up at the line of scrimmage.
    PlayStart {
        /// Side on offense.
        offense: TeamSide,
        /// Current down (`1..=4`).
        down: u8,
        /// Yards needed for a first down (`>= 1`).
        yards_to_go: i32,
        /// Selected offensive play slot (`0..=7`).
        play_slot: u8,
        /// Whether defense guessed the exact play.
        play_guessed: bool,
    },
    /// Ball snapped and live play begun.
    Snap {
        /// Side on offense.
        offense: TeamSide,
        /// Selected offensive play slot (`0..=7`).
        play_slot: u8,
        /// Whether this is a pass play.
        is_pass: bool,
        /// Whether defense guessed the exact play.
        play_guessed: bool,
    },
    /// Scrimmage play ended (tackle, out of bounds, touchdown, incomplete, or turnover).
    PlayEnd {
        /// Side that started the play on offense.
        offense: TeamSide,
        /// Net yardage gained (`< 0` on loss/sack, `0` on incomplete).
        gain: i32,
        /// Whether the offense earned a first down.
        first_down: bool,
        /// Whether possession changed on a turnover (interception, fumble, or downs).
        turnover: bool,
        /// Whether the play ended on an incomplete pass.
        incomplete: bool,
        /// Whether the quarterback was sacked.
        sack: bool,
    },
    /// Points awarded to `side`.
    Score {
        /// Scoring team.
        side: TeamSide,
        /// Kind of score.
        kind: ScoreKind,
        /// Points awarded.
        points: u16,
        /// Updated away score.
        away_score: u16,
        /// Updated home score.
        home_score: u16,
    },
}

/// Deterministic gameplay formula and decision seams for [`crate::MatchState`].
///
/// Every method defaults to Audible's exact vanilla compiled Rust formula so
/// unoverridden slots remain bit-for-bit identical to [`VanillaRules`].
pub trait MatchRules: fmt::Debug + Send + Sync {
    /// Converts a player's `max_speed` rating (`6..=100`) to yards per 60 Hz tick.
    fn rating_to_speed(&self, rating: u8) -> f32 {
        0.095 + (f32::from(rating.clamp(6, 100)) / 100.0) * 0.085
    }

    /// Percent chance (`0..=100`) for a ball carrier to break a tackle.
    fn break_tackle_chance(&self, carrier_power: u8, def_hit: u8, stiff_arm: bool) -> u8 {
        let raw = if stiff_arm {
            (22 + carrier_power / 3).saturating_sub(def_hit / 4)
        } else {
            (12 + carrier_power / 4).saturating_sub(def_hit / 4)
        };
        raw.min(48)
    }

    /// Percent chance (`0..=100`) of a fumble on a completed tackle.
    fn fumble_chance(&self, def_hit: u8, carrier_control: u8) -> u8 {
        (def_hit.saturating_sub(carrier_control) / 8).min(4)
    }

    /// Percent chance (`0..=100`) for an open receiver to secure a pass.
    fn catch_chance(&self, qb_accuracy: u8, receiver_skill: u8) -> u8 {
        ((u16::from(qb_accuracy) + u16::from(receiver_skill)) / 2 + 24).min(94) as u8
    }

    /// Percent chance (`0..=100`) for a closely positioned defender to intercept a pass.
    fn interception_chance(&self, def_int: u8) -> u8 {
        (25 + def_int / 3).min(68)
    }

    /// Maximum field-goal range (yards) for a kicker's `kicking_ability` rating.
    fn field_goal_max_range(&self, kicking_ability: u8) -> f32 {
        30.0 + f32::from(kicking_ability) * 0.30
    }

    /// Points awarded for `kind`.
    fn score_points(&self, kind: ScoreKind) -> u16 {
        match kind {
            ScoreKind::Touchdown => 6,
            ScoreKind::FieldGoal => 3,
            ScoreKind::ExtraPoint => 1,
            ScoreKind::Safety => 2,
        }
    }

    /// Optional CPU offensive play-calling override.
    ///
    /// Returning [`CpuPlayChoice::Default`] runs the compiled Rust vanilla logic.
    fn cpu_offense_choice(
        &self,
        _down: u8,
        _yards_to_go: i32,
        _dist_to_goal: i32,
        _pass_bias: u8,
    ) -> CpuPlayChoice {
        CpuPlayChoice::Default
    }
}

/// Zero-overhead vanilla rules implementation using Audible's compiled Rust defaults.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct VanillaRules;

impl MatchRules for VanillaRules {}
