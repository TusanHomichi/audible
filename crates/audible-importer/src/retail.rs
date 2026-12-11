//! What the retail cartridge holds beyond the format's own rules. A
//! decoded league that breaks one of these is not the retail data (a
//! different dump would already fail the identity check; these guard the
//! decoders themselves).

use audible_schema::League;
use audible_schema::rules::TEAM_COUNT;

/// Games in the retail schedule.
pub const GAMES: usize = 224;
/// Games each team plays.
pub const GAMES_PER_TEAM: usize = 16;

/// Every way `league` differs from the retail shape.
#[must_use]
pub fn deviations(league: &League) -> Vec<String> {
    let mut out = Vec::new();
    let games: Vec<_> = league.schedule.iter().flatten().collect();
    if games.len() != GAMES {
        out.push(format!(
            "{} games scheduled, retail has {GAMES}",
            games.len()
        ));
    }
    let mut played = [0usize; TEAM_COUNT];
    for g in &games {
        for t in [g.away, g.home] {
            if let Some(n) = played.get_mut(usize::from(t)) {
                *n += 1;
            }
        }
    }
    for (t, n) in played.iter().enumerate() {
        if *n != GAMES_PER_TEAM {
            out.push(format!(
                "team {t} plays {n} games, retail teams play {GAMES_PER_TEAM}"
            ));
        }
    }
    let half = TEAM_COUNT / 2;
    for (c, picks) in league.all_stars.iter().enumerate() {
        for (k, pick) in picks.iter().enumerate() {
            if usize::from(pick.team) / half != c {
                out.push(format!(
                    "all-star entry {k} of conference {c} names team {} of the other conference",
                    pick.team
                ));
            }
        }
    }
    out
}
