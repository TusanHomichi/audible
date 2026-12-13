//! Post-merge rules the kit's type model cannot express, run on the
//! composed league after every pack applied. The counts below are the
//! league's shape; the type model ([`crate::spec`]) holds every table to
//! them, and the name and play-name character sets too.
//!
//! Each rule keeps a pack encodable in the cartridge's layout, or playable:
//!
//! - player names: the first/last split is stored by letter case, so a
//!   last name starts with a capital; at most 16 characters together; and
//!   one heap of 10,550 bytes holds every name plus a jersey byte per
//!   player. Mounted content uses the kit's byte budget for this heap.
//!   An edited league can also be checked before writing a pack;
//! - menu play names end without a space (the cartridge pads them with
//!   spaces);
//! - no team plays itself or plays twice in one week;
//! - an all-star entry names a slot of its own position class;
//! - script ids fit the byte that stores them.

use crate::finding::Finding;
use crate::model::{self, Game, League};
use crate::position::{PositionClass, SLOT_LABELS};
use kit_diag::JsonPointer;
use std::collections::BTreeMap;

/// Teams in a league.
pub const TEAM_COUNT: usize = 28;
/// All-star conferences.
pub const CONFERENCES: usize = 2;
/// Menu slots (0-3 run, 4-7 pass).
pub const MENU_SLOTS: usize = 8;
/// Options per menu slot.
pub const MENU_OPTIONS: usize = 8;
/// Weeks in a season.
pub const WEEKS: usize = 17;
/// Games one week may hold.
pub const MAX_GAMES_PER_WEEK: usize = 14;
/// Bytes of the shared name heap (a jersey byte plus the name per player).
pub const NAME_HEAP_BYTES: usize = 10_550;
/// Characters of a player's first and last name together.
pub const NAME_MAX_CHARS: usize = 16;
/// Highest script id (stored in a byte).
pub const MAX_SCRIPT_ID: u16 = 255;

fn at<I: ToString>(tokens: impl IntoIterator<Item = I>) -> JsonPointer {
    JsonPointer::from_tokens(tokens.into_iter().map(|t| t.to_string()))
}

/// Whether `first` and `last` (each already in its character set) can be
/// stored with the split recoverable.
fn name_problem(first: &str, last: &str) -> Option<String> {
    if !last.bytes().next().is_some_and(|b| b.is_ascii_uppercase()) {
        return Some(format!(
            "last_name {last:?} must start with A-Z (the first capital starts it)"
        ));
    }
    let chars = first.len() + last.len();
    (chars > NAME_MAX_CHARS).then(|| {
        format!("the name has {chars} characters; first and last together allow {NAME_MAX_CHARS}")
    })
}

fn names(league: &League, out: &mut Vec<Finding>) {
    for (t, roster) in league.rosters.iter().enumerate() {
        for (s, player) in roster.0.iter().enumerate() {
            let p = &player.profile;
            if let Some(problem) = name_problem(&p.first_name, &p.last_name) {
                out.push(Finding::new(model::ROSTERS, at([t, s]), problem));
            }
        }
    }
}

// A standalone typed league has no pack, ledger or source files. Retain the
// largest contributors for that diagnostic. Loading uses the kit's budget
// instead, so it can attribute the excess to the layer that caused it.
fn unmounted_heap(league: &League, out: &mut Vec<Finding>) {
    let mut used = Vec::new();
    for (t, roster) in league.rosters.iter().enumerate() {
        for (s, player) in roster.0.iter().enumerate() {
            let p = &player.profile;
            used.push((1 + p.first_name.len() + p.last_name.len(), t, s));
        }
    }
    let total: usize = used.iter().map(|(n, ..)| n).sum();
    if total > NAME_HEAP_BYTES {
        used.sort_by(|a, b| b.cmp(a));
        let largest: Vec<String> = used
            .iter()
            .take(5)
            .map(|(n, t, s)| format!("/{t}/{s} ({}, {n} bytes)", SLOT_LABELS[*s]))
            .collect();
        out.push(Finding::new(
            model::ROSTERS,
            JsonPointer::root(),
            format!(
                "player names need {total} bytes (a jersey byte plus the name each) but the \
                 name heap holds {NAME_HEAP_BYTES}; largest: {}",
                largest.join(", ")
            ),
        ));
    }
}

fn plays(league: &League, out: &mut Vec<Finding>) {
    for (slot, options) in league.plays.menu.iter().enumerate() {
        for (option, play) in options.iter().enumerate() {
            if play.name.ends_with(' ') {
                out.push(Finding::new(
                    model::PLAYS,
                    at([
                        "menu".to_string(),
                        slot.to_string(),
                        option.to_string(),
                        "name".into(),
                    ]),
                    format!(
                        "play name {:?} ends with a space, which the cartridge's padding drops",
                        play.name
                    ),
                ));
            }
        }
    }
    for (field, pool) in [
        ("offense_scripts", &league.plays.offense_scripts),
        ("defense_scripts", &league.plays.defense_scripts),
    ] {
        for id in pool.keys().filter(|id| **id > MAX_SCRIPT_ID) {
            out.push(Finding::new(
                model::PLAYS,
                at([field.to_string(), id.to_string()]),
                format!("script id {id} does not fit a byte (at most {MAX_SCRIPT_ID})"),
            ));
        }
    }
}

fn all_stars(league: &League, out: &mut Vec<Finding>) {
    for (c, picks) in league.all_stars.iter().enumerate() {
        for (k, pick) in picks.iter().enumerate() {
            let own = PositionClass::of_slot(k);
            let named = PositionClass::of_slot(usize::from(pick.slot));
            if own != named {
                out.push(Finding::new(
                    model::ALL_STARS,
                    at([c.to_string(), k.to_string(), "slot".into()]),
                    format!(
                        "entry {} must name a slot of its own position class, not {}",
                        SLOT_LABELS[k],
                        SLOT_LABELS.get(usize::from(pick.slot)).unwrap_or(&"?")
                    ),
                ));
            }
        }
    }
}

/// No team plays itself, and none plays twice in one week: each repeat
/// is reported at its slot, naming the game it repeats.
fn schedule(weeks: &[Vec<Game>], out: &mut Vec<Finding>) {
    for (w, games) in weeks.iter().enumerate() {
        let mut first: BTreeMap<u8, usize> = BTreeMap::new();
        for (g, game) in games.iter().enumerate() {
            if game.away == game.home {
                out.push(Finding::new(
                    model::SCHEDULE,
                    at([w, g]),
                    format!("team {} plays itself", game.away),
                ));
            }
            // A self-match still occupies one appearance for this team.
            let home = (game.home != game.away).then_some(("home", game.home));
            for (side, team) in std::iter::once(("away", game.away)).chain(home) {
                let earlier = *first.entry(team).or_insert(g);
                if earlier != g {
                    out.push(Finding::new(
                        model::SCHEDULE,
                        at([w.to_string(), g.to_string(), side.into()]),
                        format!("team {team} already plays game {earlier} of week {w}"),
                    ));
                }
            }
        }
    }
}

/// Every rule, including the byte limit, over an in-memory league.
#[must_use]
pub fn check(league: &League) -> Vec<Finding> {
    let mut out = after_budget(league);
    unmounted_heap(league, &mut out);
    out
}

pub(crate) fn after_budget(league: &League) -> Vec<Finding> {
    let mut out = Vec::new();
    names(league, &mut out);
    plays(league, &mut out);
    all_stars(league, &mut out);
    schedule(&league.schedule, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_the_case_split_and_the_joint_length() {
        assert_eq!(name_problem("ada", "QUILL"), None);
        assert_eq!(name_problem("", "QUILL"), None);
        assert_eq!(name_problem("j. r.", "OX ."), None);
        assert!(name_problem("ada", "").is_some(), "empty last");
        assert!(
            name_problem("ada", " QUILL").is_some(),
            "last starts with a space"
        );
        assert!(
            name_problem("ada", ".QUILL").is_some(),
            "last starts with a dot"
        );
        assert!(
            name_problem("abcdefgh", "ABCDEFGH").is_none(),
            "16 is the limit"
        );
        assert!(
            name_problem("abcdefgh", "ABCDEFGHI").is_some(),
            "17 is over"
        );
    }

    fn week(games: &[(u8, u8)]) -> Vec<Finding> {
        let week = games
            .iter()
            .map(|&(away, home)| Game { away, home })
            .collect();
        let mut out = Vec::new();
        schedule(&[week], &mut out);
        out
    }

    #[test]
    fn a_team_plays_once_a_week() {
        assert!(week(&[(0, 1), (2, 3), (4, 5)]).is_empty());
        let shown = |games: &[(u8, u8)]| -> Vec<String> {
            week(games).iter().map(ToString::to_string).collect()
        };
        assert_eq!(
            shown(&[(0, 1), (0, 2)]),
            ["schedule.json#/0/1/away: team 0 already plays game 0 of week 0"],
            "away twice"
        );
        assert_eq!(
            shown(&[(1, 0), (2, 0)]),
            ["schedule.json#/0/1/home: team 0 already plays game 0 of week 0"],
            "home twice"
        );
        assert_eq!(
            shown(&[(3, 0), (2, 4), (0, 5)]),
            ["schedule.json#/0/2/away: team 0 already plays game 0 of week 0"],
            "home, then away in another game"
        );
        assert_eq!(
            shown(&[(0, 1), (1, 0)]).len(),
            2,
            "a rematch the same week repeats both teams"
        );
        assert_eq!(
            shown(&[(4, 4), (4, 5)]),
            [
                "schedule.json#/0/0: team 4 plays itself",
                "schedule.json#/0/1/away: team 4 already plays game 0 of week 0",
            ]
        );
        assert_eq!(
            shown(&[(5, 4), (4, 4), (6, 4)]),
            [
                "schedule.json#/0/1: team 4 plays itself",
                "schedule.json#/0/1/away: team 4 already plays game 0 of week 0",
                "schedule.json#/0/2/home: team 4 already plays game 0 of week 0",
            ]
        );
        assert_eq!(
            shown(&[(4, 4)]),
            ["schedule.json#/0/0: team 4 plays itself"]
        );
    }
}
