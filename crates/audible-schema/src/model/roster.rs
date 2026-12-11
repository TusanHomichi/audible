//! Players: one logical record per roster slot.
//!
//! The cartridge spreads a player over three physical tables (a name heap
//! record with the jersey, an attribute record with the face, and team
//! simulation bytes); the pack holds the merged record and the importer
//! owns the split.

use crate::finding::Finding;
use crate::position::{PositionClass, SLOT_LABELS, SLOTS};
use crate::rating::Rating;
use kit_diag::JsonPointer;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// What every player has, whatever the slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// First name: `a`-`z`, space and `.` (the cartridge marks the
    /// first/last split by case).
    pub first_name: String,
    /// Last name: starts with `A`-`Z`, then `A`-`Z`, space and `.`.
    pub last_name: String,
    /// Jersey number `0..=99`, stored as one BCD byte.
    pub jersey: u8,
    /// Face id `0..=0xD4`.
    pub face: u8,
    /// Rushing speed.
    pub rush_speed: Rating,
    /// Rushing power.
    pub rushing_power: Rating,
    /// Maximum speed.
    pub max_speed: Rating,
    /// Hitting power.
    pub hitting_power: Rating,
}

/// Quarterback ratings and simulation values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuarterbackRatings {
    /// Passing speed.
    pub pass_speed: Rating,
    /// Pass control.
    pub pass_control: Rating,
    /// Passing accuracy.
    pub pass_accuracy: Rating,
    /// Avoiding the pass rush.
    pub avoid_pass_block: Rating,
    /// Simulation rushing (nibble).
    pub sim_rushing: u8,
    /// Simulation passing (nibble).
    pub sim_passing: u8,
    /// Simulation pocket presence (byte).
    pub sim_pocket: u8,
}

/// Running back, receiver and tight end ratings and simulation values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillRatings {
    /// Ball control.
    pub ball_control: Rating,
    /// Receiving.
    pub receiving: Rating,
    /// Simulation rushing (nibble).
    pub sim_rushing: u8,
    /// Simulation catching (nibble).
    pub sim_catching: u8,
    /// Simulation yards per catch (nibble).
    pub sim_yards_per_catch: u8,
    /// Simulation targets (nibble).
    pub sim_targets: u8,
}

/// Defender ratings and simulation values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DefenderRatings {
    /// Pass interceptions.
    pub pass_interceptions: Rating,
    /// Quickness.
    pub quickness: Rating,
    /// Simulation pass rush (byte).
    pub sim_pass_rush: u8,
    /// Simulation coverage (byte).
    pub sim_coverage: u8,
}

/// Kicker and punter ratings and simulation value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KickerRatings {
    /// Kicking ability.
    pub kicking_ability: Rating,
    /// Avoiding the kick block.
    pub avoid_kick_block: Rating,
    /// Simulation kicking (nibble: the kicker's is the team byte's high
    /// nibble, the punter's the low one).
    pub sim_kicking: u8,
}

/// The class-specific part of a player, chosen by the slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    /// Slots `QB1`, `QB2`.
    Quarterback(QuarterbackRatings),
    /// Slots `RB1`..`TE2`.
    Skill(SkillRatings),
    /// Slots `C`..`RT`: no extra fields.
    Lineman,
    /// Slots `RE`..`SS`.
    Defender(DefenderRatings),
    /// Slots `K`, `P`.
    Kicker(KickerRatings),
}

impl Role {
    /// The class this role belongs to.
    #[must_use]
    pub const fn class(&self) -> PositionClass {
        match self {
            Self::Quarterback(_) => PositionClass::Quarterback,
            Self::Skill(_) => PositionClass::Skill,
            Self::Lineman => PositionClass::Lineman,
            Self::Defender(_) => PositionClass::Defender,
            Self::Kicker(_) => PositionClass::Kicker,
        }
    }
}

/// One player: the profile plus the slot's class fields, spelled as one
/// flat object in the pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Player {
    /// Name, jersey, face and base ratings.
    pub profile: Profile,
    /// The slot class's fields.
    pub role: Role,
}

fn object(value: impl Serialize) -> Map<String, Value> {
    match serde_json::to_value(value) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

const PROFILE_FIELDS: [&str; 8] = [
    "first_name",
    "last_name",
    "jersey",
    "face",
    "rush_speed",
    "rushing_power",
    "max_speed",
    "hitting_power",
];

impl Player {
    /// The flat wire object.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut m = object(&self.profile);
        match &self.role {
            Role::Quarterback(r) => m.extend(object(r)),
            Role::Skill(r) => m.extend(object(r)),
            Role::Lineman => {}
            Role::Defender(r) => m.extend(object(r)),
            Role::Kicker(r) => m.extend(object(r)),
        }
        Value::Object(m)
    }

    /// Decodes the flat wire object of a `class` slot.
    ///
    /// # Errors
    ///
    /// The object is not one, misses a field, or carries a field the
    /// class does not have.
    pub fn from_value(class: PositionClass, value: Value) -> Result<Self, String> {
        let Value::Object(mut rest) = value else {
            return Err("a player must be an object".into());
        };
        let profile: Map<String, Value> = PROFILE_FIELDS
            .iter()
            .filter_map(|k| rest.remove_entry(*k))
            .collect();
        let profile: Profile =
            serde_json::from_value(Value::Object(profile)).map_err(|e| e.to_string())?;
        let rest = Value::Object(rest);
        let role = match class {
            PositionClass::Quarterback => serde_json::from_value(rest).map(Role::Quarterback),
            PositionClass::Skill => serde_json::from_value(rest).map(Role::Skill),
            PositionClass::Defender => serde_json::from_value(rest).map(Role::Defender),
            PositionClass::Kicker => serde_json::from_value(rest).map(Role::Kicker),
            PositionClass::Lineman => match rest {
                Value::Object(m) if m.is_empty() => Ok(Role::Lineman),
                Value::Object(m) => {
                    let names: Vec<&String> = m.keys().collect();
                    return Err(format!("a lineman has no field {names:?}"));
                }
                _ => unreachable!("built as an object"),
            },
        }
        .map_err(|e| e.to_string())?;
        Ok(Self { profile, role })
    }
}

/// One team's 30 players in slot order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamRoster(pub Vec<Player>);

impl TeamRoster {
    /// The wire array.
    #[must_use]
    pub fn to_value(&self) -> Value {
        Value::Array(self.0.iter().map(Player::to_value).collect())
    }

    /// Decodes team `team` of `rosters.json`.
    ///
    /// # Errors
    ///
    /// The team is not an array of exactly 30 players, or a player does
    /// not decode as its slot's class.
    pub fn from_value(team: usize, value: Value) -> Result<Self, Finding> {
        let at = JsonPointer::from_tokens([team.to_string()]);
        let fail =
            |pointer: JsonPointer, message: String| Finding::new(super::ROSTERS, pointer, message);
        let Value::Array(players) = value else {
            return Err(fail(at, "a team roster must be an array".into()));
        };
        if players.len() != SLOTS {
            let n = players.len();
            return Err(fail(
                at,
                format!("a team has exactly {SLOTS} slots, found {n}"),
            ));
        }
        players
            .into_iter()
            .enumerate()
            .map(|(slot, v)| {
                let class = PositionClass::of_slot(slot).expect("slot < SLOTS");
                Player::from_value(class, v).map_err(|e| {
                    let label = SLOT_LABELS[slot];
                    fail(at.child(slot.to_string()), format!("{label}: {e}"))
                })
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }
}
