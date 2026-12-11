//! Typed records of every pack document, and their wire form.
//!
//! The kit composes and shape-checks the JSON ([`crate::spec`]); these
//! types are what the importer writes and what the game reads once the
//! composed documents pass [`crate::rules`].

mod plays;
mod roster;
mod season;
mod team;

pub use plays::{Call, MenuPlay, Plays, ScriptEntry};
pub use roster::{
    DefenderRatings, KickerRatings, Player, Profile, QuarterbackRatings, Role, SkillRatings,
    TeamRoster,
};
pub use season::{AllStarPick, Game, Season};
pub use team::{BaseFormation, CutsceneUniform, Kit, OffensePreference, Playbook, Team, Uniform};

use crate::finding::Finding;
use kit_diag::JsonPointer;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// `teams.json`: 28 team records.
pub const TEAMS: &str = "teams.json";
/// `rosters.json`: 28 teams of 30 players.
pub const ROSTERS: &str = "rosters.json";
/// `playbooks.json`: 28 playbooks.
pub const PLAYBOOKS: &str = "playbooks.json";
/// `plays.json`: the play menu and the script pools.
pub const PLAYS: &str = "plays.json";
/// `all_stars.json`: two conference all-star rosters of 30 entries.
pub const ALL_STARS: &str = "all_stars.json";
/// `schedule.json`: 17 weeks of games.
pub const SCHEDULE: &str = "schedule.json";
/// `season.json`: year, clock and the computer boost table.
pub const SEASON: &str = "season.json";

/// Every document file, in a fixed order.
pub const FILES: [&str; 7] = [
    TEAMS, ROSTERS, PLAYBOOKS, PLAYS, ALL_STARS, SCHEDULE, SEASON,
];

/// The kit document name of a document file (its stem).
#[must_use]
pub fn doc_name(file: &str) -> &str {
    file.strip_suffix(".json").unwrap_or(file)
}

/// A whole league: every document of a root pack, typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct League {
    /// Team records, by team position.
    pub teams: Vec<Team>,
    /// Rosters, by team position.
    pub rosters: Vec<TeamRoster>,
    /// Playbooks, by team position.
    pub playbooks: Vec<Playbook>,
    /// The play menu and the script pools.
    pub plays: Plays,
    /// All-star rosters: conference 0, then conference 1.
    pub all_stars: Vec<Vec<AllStarPick>>,
    /// Weeks of games, in order.
    pub schedule: Vec<Vec<Game>>,
    /// Season constants.
    pub season: Season,
}

fn json(value: impl Serialize) -> Value {
    serde_json::to_value(value).expect("records serialize to JSON")
}

fn whole<T: DeserializeOwned>(file: &'static str, value: Value) -> Result<T, Finding> {
    serde_json::from_value(value)
        .map_err(|e| Finding::new(file, JsonPointer::root(), e.to_string()))
}

fn rows<T: DeserializeOwned>(file: &'static str, value: Value) -> Result<Vec<T>, Finding> {
    let Value::Array(items) = value else {
        return Err(Finding::new(file, JsonPointer::root(), "expected an array"));
    };
    items
        .into_iter()
        .enumerate()
        .map(|(i, v)| {
            serde_json::from_value(v).map_err(|e| {
                Finding::new(
                    file,
                    JsonPointer::from_tokens([i.to_string()]),
                    e.to_string(),
                )
            })
        })
        .collect()
}

impl League {
    /// Every document's wire value, keyed by file, in [`FILES`] order.
    #[must_use]
    pub fn to_docs(&self) -> Vec<(&'static str, Value)> {
        vec![
            (TEAMS, json(&self.teams)),
            (
                ROSTERS,
                Value::Array(self.rosters.iter().map(TeamRoster::to_value).collect()),
            ),
            (PLAYBOOKS, json(&self.playbooks)),
            (PLAYS, json(&self.plays)),
            (ALL_STARS, json(&self.all_stars)),
            (SCHEDULE, json(&self.schedule)),
            (SEASON, json(&self.season)),
        ]
    }

    /// Decodes composed documents (`doc(file)` gives each one's wire
    /// value), collecting a finding per document that fails.
    ///
    /// # Errors
    ///
    /// Every document that is missing or does not decode.
    pub fn from_docs(
        mut doc: impl FnMut(&'static str) -> Option<Value>,
    ) -> Result<Self, Vec<Finding>> {
        fn read<T>(
            findings: &mut Vec<Finding>,
            file: &'static str,
            value: Option<Value>,
            decode: impl FnOnce(Value) -> Result<T, Finding>,
        ) -> Option<T> {
            let Some(value) = value else {
                findings.push(Finding::new(file, JsonPointer::root(), "document missing"));
                return None;
            };
            decode(value).map_err(|f| findings.push(f)).ok()
        }
        let mut f = Vec::new();
        let teams = read(&mut f, TEAMS, doc(TEAMS), |v| rows(TEAMS, v));
        let rosters = read(&mut f, ROSTERS, doc(ROSTERS), |v| match v {
            Value::Array(teams) => teams
                .into_iter()
                .enumerate()
                .map(|(t, v)| TeamRoster::from_value(t, v))
                .collect(),
            _ => Err(Finding::new(
                ROSTERS,
                JsonPointer::root(),
                "expected an array",
            )),
        });
        let playbooks = read(&mut f, PLAYBOOKS, doc(PLAYBOOKS), |v| rows(PLAYBOOKS, v));
        let plays = read(&mut f, PLAYS, doc(PLAYS), |v| whole(PLAYS, v));
        let all_stars = read(&mut f, ALL_STARS, doc(ALL_STARS), |v| rows(ALL_STARS, v));
        let schedule = read(&mut f, SCHEDULE, doc(SCHEDULE), |v| rows(SCHEDULE, v));
        let season = read(&mut f, SEASON, doc(SEASON), |v| whole(SEASON, v));
        match (
            teams, rosters, playbooks, plays, all_stars, schedule, season,
        ) {
            (
                Some(teams),
                Some(rosters),
                Some(playbooks),
                Some(plays),
                Some(all_stars),
                Some(schedule),
                Some(season),
            ) => Ok(Self {
                teams,
                rosters,
                playbooks,
                plays,
                all_stars,
                schedule,
                season,
            }),
            _ => Err(f),
        }
    }
}
