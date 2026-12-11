//! Post-merge rules the kit's type model cannot express, run on the
//! composed league after every pack applied.
//!
//! Each one keeps a pack encodable in the cartridge's layout:
//!
//! - fixed counts (28 teams, 30 slots, 8x8 menu, 2x30 all-stars, 17 weeks);
//! - player names: the first/last split is stored by letter case, so each
//!   part has its own charset; at most 16 characters together; and one
//!   heap of 10,550 bytes holds every name plus a jersey byte per player
//!   (a kit budget sums one field of a top-level table);
//! - menu play names in the play-name charset;
//! - at most 14 games a week, and no team plays itself;
//! - an all-star entry names a slot of its own position class;
//! - script ids fit the byte that stores them.

use crate::finding::Finding;
use crate::model::{self, League};
use crate::position::{PositionClass, SLOT_LABELS, SLOTS};
use kit_diag::JsonPointer;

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

fn count(
    out: &mut Vec<Finding>,
    file: &'static str,
    pointer: JsonPointer,
    what: &str,
    want: usize,
    found: usize,
) {
    if want != found {
        out.push(Finding::new(
            file,
            pointer,
            format!("{what}: exactly {want} expected, found {found}"),
        ));
    }
}

/// Whether `first` and `last` can be stored with the split recoverable.
fn name_problem(first: &str, last: &str) -> Option<String> {
    let first_ok = first
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b == b' ' || b == b'.');
    if !first_ok {
        return Some(format!(
            "first_name {first:?} may hold only a-z, space and '.' (case marks the split)"
        ));
    }
    let mut last_bytes = last.bytes();
    let head_ok = last_bytes.next().is_some_and(|b| b.is_ascii_uppercase());
    let tail_ok = last_bytes.all(|b| b.is_ascii_uppercase() || b == b' ' || b == b'.');
    if !(head_ok && tail_ok) {
        return Some(format!(
            "last_name {last:?} must start with A-Z and hold only A-Z, space and '.'"
        ));
    }
    let chars = first.len() + last.len();
    (chars > NAME_MAX_CHARS).then(|| {
        format!("the name has {chars} characters; first and last together allow {NAME_MAX_CHARS}")
    })
}

fn names(league: &League, out: &mut Vec<Finding>) {
    let mut used = Vec::new();
    for (t, roster) in league.rosters.iter().enumerate() {
        for (s, player) in roster.0.iter().enumerate() {
            let p = &player.profile;
            if let Some(problem) = name_problem(&p.first_name, &p.last_name) {
                out.push(Finding::new(model::ROSTERS, at([t, s]), problem));
            }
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

fn play_name_ok(name: &str) -> bool {
    !name.ends_with(' ')
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ' || b == b';')
}

fn plays(league: &League, out: &mut Vec<Finding>) {
    let menu = &league.plays.menu;
    count(
        out,
        model::PLAYS,
        at(["menu"]),
        "menu slots",
        MENU_SLOTS,
        menu.len(),
    );
    for (slot, options) in menu.iter().enumerate() {
        count(
            out,
            model::PLAYS,
            at(["menu".to_string(), slot.to_string()]),
            "options per menu slot",
            MENU_OPTIONS,
            options.len(),
        );
        for (option, play) in options.iter().enumerate() {
            if !play_name_ok(&play.name) {
                out.push(Finding::new(
                    model::PLAYS,
                    at(["menu".to_string(), slot.to_string(), option.to_string(), "name".into()]),
                    format!(
                        "play name {:?} may hold only A-Z, 0-9, space and ';', and no trailing space",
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
    count(
        out,
        model::ALL_STARS,
        JsonPointer::root(),
        "conferences",
        CONFERENCES,
        league.all_stars.len(),
    );
    for (c, picks) in league.all_stars.iter().enumerate() {
        count(
            out,
            model::ALL_STARS,
            at([c]),
            "all-star entries",
            SLOTS,
            picks.len(),
        );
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

/// Every rule, over a composed league.
#[must_use]
pub fn check(league: &League) -> Vec<Finding> {
    let mut out = Vec::new();
    count(
        &mut out,
        model::TEAMS,
        JsonPointer::root(),
        "teams",
        TEAM_COUNT,
        league.teams.len(),
    );
    count(
        &mut out,
        model::ROSTERS,
        JsonPointer::root(),
        "team rosters",
        TEAM_COUNT,
        league.rosters.len(),
    );
    count(
        &mut out,
        model::PLAYBOOKS,
        JsonPointer::root(),
        "playbooks",
        TEAM_COUNT,
        league.playbooks.len(),
    );
    count(
        &mut out,
        model::SCHEDULE,
        JsonPointer::root(),
        "weeks",
        WEEKS,
        league.schedule.len(),
    );
    count(
        &mut out,
        model::SEASON,
        at(["computer_boost"]),
        "computer boost weeks",
        WEEKS,
        league.season.computer_boost.len(),
    );
    names(league, &mut out);
    plays(league, &mut out);
    all_stars(league, &mut out);
    for (w, games) in league.schedule.iter().enumerate() {
        if games.len() > MAX_GAMES_PER_WEEK {
            out.push(Finding::new(
                model::SCHEDULE,
                at([w]),
                format!(
                    "a week holds at most {MAX_GAMES_PER_WEEK} games, found {}",
                    games.len()
                ),
            ));
        }
        for (g, game) in games.iter().enumerate() {
            if game.away == game.home {
                out.push(Finding::new(
                    model::SCHEDULE,
                    at([w, g]),
                    format!("team {} plays itself", game.away),
                ));
            }
        }
    }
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
        assert!(name_problem("Ada", "QUILL").is_some(), "capital in first");
        assert!(name_problem("ada", "Quill").is_some(), "lowercase in last");
        assert!(name_problem("ada", "").is_some(), "empty last");
        assert!(
            name_problem("ada", " QUILL").is_some(),
            "last starts with a space"
        );
        assert!(name_problem("ada", "QU-ILL").is_some(), "charset");
        assert!(
            name_problem("abcdefgh", "ABCDEFGH").is_none(),
            "16 is the limit"
        );
        assert!(
            name_problem("abcdefgh", "ABCDEFGHI").is_some(),
            "17 is over"
        );
    }

    #[test]
    fn play_names_use_the_play_charset() {
        assert!(play_name_ok("SLOT 3;X"));
        assert!(!play_name_ok("SLOT "));
        assert!(!play_name_ok("slot"));
        assert!(!play_name_ok("SLOT-3"));
    }
}
