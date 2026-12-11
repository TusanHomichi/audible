//! Team records (`teams.json`) and playbooks (`playbooks.json`).

use serde::{Deserialize, Serialize};

/// How strongly the computer leans to the run or the pass, as the
/// cartridge's `0..=3` code orders it (community-documented meaning).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OffensePreference {
    /// Code 0: a little more rushing.
    LeanRun,
    /// Code 1: heavy rushing.
    HeavyRun,
    /// Code 2: a little more passing.
    LeanPass,
    /// Code 3: heavy passing.
    HeavyPass,
}

impl OffensePreference {
    /// Every value in code order.
    pub const ALL: [Self; 4] = [
        Self::LeanRun,
        Self::HeavyRun,
        Self::LeanPass,
        Self::HeavyPass,
    ];

    /// The cartridge code.
    #[must_use]
    pub fn code(self) -> u8 {
        Self::ALL
            .iter()
            .position(|p| *p == self)
            .map_or(0, |i| i as u8)
    }

    /// The value of a cartridge code.
    #[must_use]
    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.get(usize::from(code)).copied()
    }
}

/// The team's base offensive set. The cartridge encodes it in code (a
/// chain of team-id compares), not in a table, so packs cannot change it:
/// the field is read-only until an engine capability takes it over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseFormation {
    /// Two backs, two receivers, one tight end (code index 0).
    TwoWide,
    /// One back, four receivers (code index 1).
    FourWide,
    /// One back, three receivers, one tight end (code index 2).
    ThreeWide,
}

impl BaseFormation {
    /// Every value in code-index order.
    pub const ALL: [Self; 3] = [Self::TwoWide, Self::FourWide, Self::ThreeWide];

    /// The index the formation code stores.
    #[must_use]
    pub fn index(self) -> u8 {
        Self::ALL
            .iter()
            .position(|p| *p == self)
            .map_or(0, |i| i as u8)
    }

    /// The formation of a code index.
    #[must_use]
    pub fn from_index(index: u8) -> Option<Self> {
        Self::ALL.get(usize::from(index)).copied()
    }
}

/// One uniform's NES palette indices (`0..=0x3F`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kit {
    /// Pants color.
    pub pants: u8,
    /// Skin color.
    pub skin: u8,
    /// Jersey color.
    pub jersey: u8,
}

/// In-game uniform colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Uniform {
    /// Home colors.
    pub home: Kit,
    /// Away colors.
    pub away: Kit,
    /// Four trailing bytes of the record whose meaning is undocumented;
    /// carried through unchanged (read-only).
    pub extra: [u8; 4],
}

/// Uniform colors of the action-sequence cutscenes: an independent field
/// that does not follow the in-game colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CutsceneUniform {
    /// Palette indices.
    pub colors: [u8; 4],
    /// Four trailing undocumented bytes (read-only).
    pub extra: [u8; 4],
}

/// One team slot. Teams are identified by position (`0..=27`); the first
/// half forms conference 0, the second conference 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Team {
    /// Run/pass bias of the computer.
    pub offense_preference: OffensePreference,
    /// Base offensive set (read-only: code-encoded).
    pub base_formation: BaseFormation,
    /// Kick returner's roster slot (`0..=15`).
    pub kick_returner: u8,
    /// Punt returner's roster slot (`0..=15`).
    pub punt_returner: u8,
    /// Simulation rush defense (nibble).
    pub sim_rush_defense: u8,
    /// Simulation pass defense (nibble).
    pub sim_pass_defense: u8,
    /// In-game uniform.
    pub uniform: Uniform,
    /// Cutscene uniform.
    pub cutscene_uniform: CutsceneUniform,
    /// Division champion screen colors.
    pub division_champ_colors: [u8; 5],
    /// Conference champion screen colors.
    pub conference_champ_colors: [u8; 4],
}

/// A team's playbook: for each of the 8 menu slots (0-3 run, 4-7 pass)
/// the option `0..=7` it uses; menu play = slot * 8 + option.
pub type Playbook = [u8; 8];
