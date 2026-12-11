//! All-star rosters, the schedule, the year, the clock and the computer
//! boost table.

use crate::error::{LayoutError, Problem, Reader, Writer};
use crate::layout::{
    ALL_STARS, CLOCK_RATE, COMPUTER_BOOST, GAMES, QUARTER_LENGTH, SCHEDULE_WINDOW, WEEK_COUNTS,
    WEEK_POINTERS, YEAR_SITES, file_of, op,
};
use audible_schema::model::{AllStarPick, Game, Season};
use audible_schema::position::SLOTS;
use audible_schema::rules::{CONFERENCES, MAX_GAMES_PER_WEEK, TEAM_COUNT, WEEKS};

const TEAM_MAX: u8 = TEAM_COUNT as u8 - 1;
const SLOT_MAX: u8 = SLOTS as u8 - 1;
const BOOST_COLUMNS: usize = 5;

/// Decodes both conferences' all-star entries.
pub(crate) fn decode_all_stars(prg: &[u8]) -> Result<Vec<Vec<AllStarPick>>, LayoutError> {
    let r = Reader::new(prg, "all-star rosters");
    (0..CONFERENCES)
        .map(|c| {
            (0..SLOTS)
                .map(|k| {
                    let at = ALL_STARS + 2 * (c * SLOTS + k);
                    Ok(AllStarPick {
                        team: r.capped(at, TEAM_MAX)?,
                        slot: r.capped(at + 1, SLOT_MAX)?,
                    })
                })
                .collect()
        })
        .collect()
}

/// Writes the all-star entries.
pub(crate) fn encode_all_stars(
    prg: &mut [u8],
    picks: &[Vec<AllStarPick>],
) -> Result<(), LayoutError> {
    let mut w = Writer::new(prg, "all-star rosters");
    if picks.len() != CONFERENCES || picks.iter().any(|p| p.len() != SLOTS) {
        return Err(w.fail(
            ALL_STARS,
            Problem::NotEncodable {
                reason: "2 x 30 entries expected".into(),
            },
        ));
    }
    for (c, conference) in picks.iter().enumerate() {
        for (k, pick) in conference.iter().enumerate() {
            let at = ALL_STARS + 2 * (c * SLOTS + k);
            let team = w.check(at, pick.team.into(), TEAM_MAX.into())?;
            let slot = w.check(at + 1, pick.slot.into(), SLOT_MAX.into())?;
            w.put(at, &[team, slot])?;
        }
    }
    Ok(())
}

/// Decodes the schedule, following each week's pointer as the game does.
pub(crate) fn decode_schedule(prg: &[u8]) -> Result<Vec<Vec<Game>>, LayoutError> {
    let r = Reader::new(prg, "schedule");
    (0..WEEKS)
        .map(|w| {
            let count = r.capped(WEEK_COUNTS + w, MAX_GAMES_PER_WEEK as u8)?;
            let p = r.word(WEEK_POINTERS + 2 * w)?;
            let first = SCHEDULE_WINDOW
                .prg_of(p)
                .filter(|at| {
                    count == 0
                        || SCHEDULE_WINDOW
                            .cpu_of(at + 2 * usize::from(count) - 1)
                            .is_some()
                })
                .ok_or_else(|| {
                    r.fail(
                        WEEK_POINTERS + 2 * w,
                        Problem::PointerOutsideWindow { pointer: p },
                    )
                })?;
            (0..usize::from(count))
                .map(|g| {
                    let at = first + 2 * g;
                    Ok(Game {
                        away: r.capped(at, TEAM_MAX)?,
                        home: r.capped(at + 1, TEAM_MAX)?,
                    })
                })
                .collect()
        })
        .collect()
}

/// Writes the schedule: the games in order from the documented start, and
/// the counts and week pointers derived from them.
pub(crate) fn encode_schedule(prg: &mut [u8], weeks: &[Vec<Game>]) -> Result<(), LayoutError> {
    let mut w = Writer::new(prg, "schedule");
    if weeks.len() != WEEKS {
        return Err(w.fail(
            WEEK_COUNTS,
            Problem::NotEncodable {
                reason: format!("{WEEKS} weeks expected"),
            },
        ));
    }
    let mut at = GAMES;
    for (i, games) in weeks.iter().enumerate() {
        let count = w.check(
            WEEK_COUNTS + i,
            u32::try_from(games.len()).unwrap_or(u32::MAX),
            MAX_GAMES_PER_WEEK as u32,
        )?;
        let ptr = SCHEDULE_WINDOW.cpu_of(at).ok_or_else(|| {
            w.fail(
                at,
                Problem::Overflow {
                    needed: at,
                    available: SCHEDULE_WINDOW.len,
                },
            )
        })?;
        w.put(WEEK_COUNTS + i, &[count])?;
        w.word(WEEK_POINTERS + 2 * i, ptr)?;
        for g in games {
            let away = w.check(at, g.away.into(), TEAM_MAX.into())?;
            let home = w.check(at + 1, g.home.into(), TEAM_MAX.into())?;
            w.put(at, &[away, home])?;
            at += 2;
        }
    }
    if SCHEDULE_WINDOW.cpu_of(at.saturating_sub(1)).is_none() {
        return Err(w.fail(
            GAMES,
            Problem::Overflow {
                needed: at - GAMES,
                available: SCHEDULE_WINDOW.len,
            },
        ));
    }
    Ok(())
}

fn immediate(
    r: &Reader<'_>,
    operand: usize,
    opcode: u8,
    shape: &'static str,
) -> Result<u8, LayoutError> {
    if r.byte(operand - 1)? != opcode {
        return Err(r.fail(operand - 1, Problem::Code { expected: shape }));
    }
    r.byte(operand)
}

/// Decodes the season constants: every year copy must agree and be four
/// ASCII digits; the clock values are operands of the instructions that
/// load them.
pub(crate) fn decode_season(prg: &[u8]) -> Result<Season, LayoutError> {
    let r = Reader::new(prg, "season year");
    let year = r.bytes(YEAR_SITES[0], 4)?;
    if let Some(i) = year.iter().position(|b| !b.is_ascii_digit()) {
        return Err(r.fail(
            YEAR_SITES[0] + i,
            Problem::OutOfRange {
                found: year[i].into(),
                max: u32::from(b'9'),
            },
        ));
    }
    for &site in &YEAR_SITES[1..] {
        if r.bytes(site, 4)? != year {
            return Err(r.fail(
                site,
                Problem::SitesDisagree {
                    other: file_of(YEAR_SITES[0]),
                },
            ));
        }
    }
    let year = year.iter().fold(0u16, |n, d| n * 10 + u16::from(d - b'0'));
    let clock = Reader::new(prg, "game clock");
    let quarter_length = immediate(&clock, QUARTER_LENGTH, op::LDA_IMM, "LDA #imm")?;
    let clock_rate = immediate(&clock, CLOCK_RATE, op::LDX_IMM, "LDX #imm")?;
    let boost = Reader::new(prg, "computer boost");
    let computer_boost = (0..WEEKS)
        .map(|w| {
            let mut row = [0u8; BOOST_COLUMNS];
            row.copy_from_slice(boost.bytes(COMPUTER_BOOST + BOOST_COLUMNS * w, BOOST_COLUMNS)?);
            Ok(row)
        })
        .collect::<Result<_, LayoutError>>()?;
    Ok(Season {
        year,
        quarter_length,
        clock_rate,
        computer_boost,
    })
}

/// Writes the season constants (the clock as `LDA #imm` / `LDX #imm`).
pub(crate) fn encode_season(prg: &mut [u8], season: &Season) -> Result<(), LayoutError> {
    let mut w = Writer::new(prg, "season");
    if season.year > 9999 {
        return Err(w.fail(
            YEAR_SITES[0],
            Problem::OutOfRange {
                found: season.year.into(),
                max: 9999,
            },
        ));
    }
    let digits = format!("{:04}", season.year);
    for site in YEAR_SITES {
        w.put(site, digits.as_bytes())?;
    }
    w.put(QUARTER_LENGTH - 1, &[op::LDA_IMM, season.quarter_length])?;
    w.put(CLOCK_RATE - 1, &[op::LDX_IMM, season.clock_rate])?;
    if season.computer_boost.len() != WEEKS {
        return Err(w.fail(
            COMPUTER_BOOST,
            Problem::NotEncodable {
                reason: format!("{WEEKS} weeks expected"),
            },
        ));
    }
    for (i, row) in season.computer_boost.iter().enumerate() {
        w.put(COMPUTER_BOOST + BOOST_COLUMNS * i, row)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weeks_follow_their_pointers() {
        let mut prg = vec![0u8; 0x34000];
        // Week 0: 2 games at GAMES + 6 (not where the counts imply).
        prg[WEEK_COUNTS] = 2;
        let at = GAMES + 6;
        let ptr = SCHEDULE_WINDOW.cpu_of(at).expect("in window");
        prg[WEEK_POINTERS..WEEK_POINTERS + 2].copy_from_slice(&ptr.to_le_bytes());
        prg[at..at + 4].copy_from_slice(&[3, 7, 27, 0]);
        for w in 1..WEEKS {
            let p = SCHEDULE_WINDOW.cpu_of(GAMES).expect("in window");
            prg[WEEK_POINTERS + 2 * w..WEEK_POINTERS + 2 * w + 2].copy_from_slice(&p.to_le_bytes());
        }
        let weeks = decode_schedule(&prg).expect("decodes");
        assert_eq!(
            weeks[0],
            [Game { away: 3, home: 7 }, Game { away: 27, home: 0 }]
        );
        assert!(weeks[1..].iter().all(Vec::is_empty));
        prg[at + 2] = 28;
        assert!(decode_schedule(&prg).is_err(), "team 28 does not exist");
        prg[at + 2] = 27;
        prg[WEEK_COUNTS + 3] = 15;
        assert!(decode_schedule(&prg).is_err(), "15 games in a week");
    }
}
