//! All-star rosters, the schedule, and season constants.

use serde::{Deserialize, Serialize};

/// One all-star roster entry: a reference to a team's roster slot. It
/// follows the slot, not the player who is in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllStarPick {
    /// Team (`teams.json` position).
    pub team: u8,
    /// Roster slot of that team; same position class as the entry's own.
    pub slot: u8,
}

/// One game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Game {
    /// Visiting team.
    pub away: u8,
    /// Home team.
    pub home: u8,
}

/// `season.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Season {
    /// The season year the cartridge shows (four digits, written at every
    /// site that holds it).
    pub year: u16,
    /// Quarter length, as the cartridge's code operand stores it.
    pub quarter_length: u8,
    /// Game clock rate, as the cartridge's code operand stores it.
    pub clock_rate: u8,
    /// The computer's per-week rating boost table: 17 weeks of 5 values.
    pub computer_boost: Vec<[u8; 5]>,
}
