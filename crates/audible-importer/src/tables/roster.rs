//! Players: name heap records, attribute records and simulation blocks.

use crate::error::{LayoutError, Problem, Reader, Writer};
use crate::layout::{
    ATTRIBUTE_DATA, ATTRIBUTE_POINTERS, ATTRIBUTE_WINDOW, NAME_HEAP_END, NAME_POINTERS,
    NAMES_WINDOW, SIM_BLOCK, SIM_DATA, SIM_POINTERS, SIM_WINDOW, TEAM_ROSTERS, Window,
};
use audible_schema::model::{
    DefenderRatings, KickerRatings, Player, Profile, QuarterbackRatings, Role, SkillRatings,
    TeamRoster,
};
use audible_schema::position::{
    DEFENDERS, FIRST_DEFENDER, KICKER, OFFENSE_SIM_SLOTS, PUNTER, PositionClass, SLOTS,
};
use audible_schema::rating::Rating;
use audible_schema::rules::TEAM_COUNT;
use audible_schema::spec::MAX_FACE;

const PLAYERS: usize = TEAM_COUNT * SLOTS;
/// Name pointers: one per player plus the heap-end sentinel.
const NAME_WORDS: usize = PLAYERS + 1;
/// Where the heap starts: right after the name pointer table.
pub(crate) const NAME_HEAP: usize = NAME_POINTERS + NAME_WORDS * 2;
/// Bytes of one team's attribute block.
pub(crate) const ATTRIBUTE_BLOCK: usize = 0x75;
/// Offsets inside a simulation block.
const SIM_PASS_RUSH: usize = 0x18;
const SIM_COVERAGE: usize = 0x23;
const SIM_KICKING: usize = 0x2E;
const SIM_TEAM: usize = 0x2F;

/// A team's defensive simulation nibbles (rush, pass).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TeamSim {
    pub(crate) rush_defense: u8,
    pub(crate) pass_defense: u8,
}

fn hi(b: u8) -> u8 {
    b >> 4
}

fn lo(b: u8) -> u8 {
    b & 0x0F
}

fn rating(n: u8) -> Rating {
    Rating::from_nibble(n & 0x0F).expect("a nibble is a ladder step")
}

fn pair(h: Rating, l: Rating) -> u8 {
    h.nibble() << 4 | l.nibble()
}

/// Decodes one name heap record: a BCD jersey byte, the first name in
/// lowercase, the last name in uppercase, no terminator.
pub(crate) fn decode_name(record: &[u8]) -> Result<(u8, String, String), Problem> {
    let (&jersey, name) = record.split_first().ok_or(Problem::Name {
        reason: "empty record",
    })?;
    let (tens, ones) = (hi(jersey), lo(jersey));
    if tens > 9 || ones > 9 {
        return Err(Problem::Bcd { byte: jersey });
    }
    if !name
        .iter()
        .all(|b| b.is_ascii_alphabetic() || *b == b' ' || *b == b'.')
    {
        return Err(Problem::Name {
            reason: "a byte outside A-Z a-z space '.'",
        });
    }
    let split = name
        .iter()
        .position(u8::is_ascii_uppercase)
        .ok_or(Problem::Name {
            reason: "no uppercase letter starts a last name",
        })?;
    let (first, last) = name.split_at(split);
    if last.iter().any(u8::is_ascii_lowercase) {
        return Err(Problem::Name {
            reason: "a lowercase letter inside the last name",
        });
    }
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    Ok((tens * 10 + ones, text(first), text(last)))
}

/// Encodes one name heap record.
pub(crate) fn encode_name(p: &Profile) -> Result<Vec<u8>, Problem> {
    if p.jersey > 99 {
        return Err(Problem::OutOfRange {
            found: p.jersey.into(),
            max: 99,
        });
    }
    let mut out = vec![((p.jersey / 10) << 4) | (p.jersey % 10)];
    out.extend_from_slice(p.first_name.as_bytes());
    out.extend_from_slice(p.last_name.as_bytes());
    // Encoding must decode back to the same split.
    match decode_name(&out) {
        Ok((_, f, l)) if f == p.first_name && l == p.last_name => Ok(out),
        _ => Err(Problem::Name {
            reason: "first name must be lowercase and last name start with an uppercase letter",
        }),
    }
}

fn pointer_table(r: &Reader<'_>, at: usize, window: Window) -> Result<Vec<usize>, LayoutError> {
    (0..TEAM_COUNT)
        .map(|t| {
            let p = r.word(at + 2 * t)?;
            window
                .prg_of(p)
                .ok_or_else(|| r.fail(at + 2 * t, Problem::PointerOutsideWindow { pointer: p }))
        })
        .collect()
}

/// The PRG ranges of all 840 name records, team-major, as the team roster
/// pointers lead to them.
fn name_records(r: &Reader<'_>) -> Result<Vec<Vec<(usize, usize)>>, LayoutError> {
    let mut words = Vec::with_capacity(NAME_WORDS);
    for i in 0..NAME_WORDS {
        let at = NAME_POINTERS + 2 * i;
        let p = r.word(at)?;
        let prg = NAMES_WINDOW
            .prg_of(p)
            .filter(|prg| (NAME_HEAP..=NAME_HEAP_END).contains(prg))
            .ok_or_else(|| r.fail(at, Problem::PointerOutsideWindow { pointer: p }))?;
        if i == 0 && prg != NAME_HEAP {
            return Err(r.fail(at, Problem::PointerOutsideWindow { pointer: p }));
        }
        if let Some(&(prev_p, prev)) = words.last()
            && prg <= prev
        {
            return Err(r.fail(
                at,
                Problem::NotIncreasing {
                    previous: prev_p,
                    next: p,
                },
            ));
        }
        words.push((p, prg));
    }
    let teams = pointer_table(r, TEAM_ROSTERS, NAMES_WINDOW)?;
    teams
        .iter()
        .enumerate()
        .map(|(t, &prg)| {
            let rel = prg.checked_sub(NAME_POINTERS).filter(|rel| rel % 2 == 0);
            let first = rel.map(|rel| rel / 2).filter(|i| i + SLOTS <= PLAYERS);
            let first = first.ok_or_else(|| {
                let pointer = NAMES_WINDOW.cpu_of(prg).unwrap_or_default();
                r.fail(
                    TEAM_ROSTERS + 2 * t,
                    Problem::PointerOutsideWindow { pointer },
                )
            })?;
            Ok((first..first + SLOTS)
                .map(|i| (words[i].1, words[i + 1].1))
                .collect())
        })
        .collect()
}

fn class(slot: usize) -> PositionClass {
    PositionClass::of_slot(slot).expect("slot < SLOTS")
}

fn player(
    r: &Reader<'_>,
    name: (usize, usize),
    attr: usize,
    sim: &[u8],
    slot: usize,
) -> Result<Player, LayoutError> {
    let record = r.bytes(name.0, name.1 - name.0)?;
    let (jersey, first_name, last_name) = decode_name(record).map_err(|p| r.fail(name.0, p))?;
    let class = class(slot);
    let a = r.bytes(attr, class.attribute_bytes())?;
    let face = a[2];
    if i64::from(face) > MAX_FACE {
        return Err(r.fail(
            attr + 2,
            Problem::OutOfRange {
                found: face.into(),
                max: u32::try_from(MAX_FACE).unwrap_or(0),
            },
        ));
    }
    let profile = Profile {
        first_name,
        last_name,
        jersey,
        face,
        rush_speed: rating(lo(a[0])),
        rushing_power: rating(hi(a[0])),
        max_speed: rating(hi(a[1])),
        hitting_power: rating(lo(a[1])),
    };
    let role = match class {
        PositionClass::Quarterback => Role::Quarterback(QuarterbackRatings {
            pass_speed: rating(hi(a[3])),
            pass_control: rating(lo(a[3])),
            pass_accuracy: rating(hi(a[4])),
            avoid_pass_block: rating(lo(a[4])),
            sim_rushing: hi(sim[2 * slot]),
            sim_passing: lo(sim[2 * slot]),
            sim_pocket: sim[2 * slot + 1],
        }),
        PositionClass::Skill => Role::Skill(SkillRatings {
            ball_control: rating(hi(a[3])),
            receiving: rating(lo(a[3])),
            sim_rushing: hi(sim[2 * slot]),
            sim_catching: lo(sim[2 * slot]),
            sim_yards_per_catch: hi(sim[2 * slot + 1]),
            sim_targets: lo(sim[2 * slot + 1]),
        }),
        PositionClass::Lineman => Role::Lineman,
        PositionClass::Defender => Role::Defender(DefenderRatings {
            pass_interceptions: rating(hi(a[3])),
            quickness: rating(lo(a[3])),
            sim_pass_rush: sim[SIM_PASS_RUSH + slot - FIRST_DEFENDER],
            sim_coverage: sim[SIM_COVERAGE + slot - FIRST_DEFENDER],
        }),
        PositionClass::Kicker => Role::Kicker(KickerRatings {
            kicking_ability: rating(hi(a[3])),
            avoid_kick_block: rating(lo(a[3])),
            sim_kicking: if slot == KICKER {
                hi(sim[SIM_KICKING])
            } else {
                lo(sim[SIM_KICKING])
            },
        }),
    };
    Ok(Player { profile, role })
}

/// Decodes every roster and each team's defensive simulation nibbles.
pub(crate) fn decode(prg: &[u8]) -> Result<(Vec<TeamRoster>, Vec<TeamSim>), LayoutError> {
    let names = name_records(&Reader::new(prg, "player names"))?;
    let r = Reader::new(prg, "player attributes");
    let attrs = pointer_table(&r, ATTRIBUTE_POINTERS, ATTRIBUTE_WINDOW)?;
    let rs = Reader::new(prg, "team simulation data");
    let sims = pointer_table(&rs, SIM_POINTERS, SIM_WINDOW)?;
    let mut rosters = Vec::with_capacity(TEAM_COUNT);
    let mut team_sims = Vec::with_capacity(TEAM_COUNT);
    for t in 0..TEAM_COUNT {
        if ATTRIBUTE_WINDOW
            .cpu_of(attrs[t] + ATTRIBUTE_BLOCK - 1)
            .is_none()
        {
            let pointer = ATTRIBUTE_WINDOW.cpu_of(attrs[t]).unwrap_or_default();
            return Err(r.fail(
                ATTRIBUTE_POINTERS + 2 * t,
                Problem::PointerOutsideWindow { pointer },
            ));
        }
        if SIM_WINDOW.cpu_of(sims[t] + SIM_BLOCK - 1).is_none() {
            let pointer = SIM_WINDOW.cpu_of(sims[t]).unwrap_or_default();
            return Err(rs.fail(
                SIM_POINTERS + 2 * t,
                Problem::PointerOutsideWindow { pointer },
            ));
        }
        let sim = rs.bytes(sims[t], SIM_BLOCK)?;
        let mut attr = attrs[t];
        let mut players = Vec::with_capacity(SLOTS);
        let reader = Reader::new(prg, "players");
        for (slot, name) in names[t].iter().enumerate() {
            players.push(player(&reader, *name, attr, sim, slot)?);
            attr += class(slot).attribute_bytes();
        }
        rosters.push(TeamRoster(players));
        team_sims.push(TeamSim {
            rush_defense: hi(sim[SIM_TEAM]),
            pass_defense: lo(sim[SIM_TEAM]),
        });
    }
    Ok((rosters, team_sims))
}

fn attribute_record(p: &Player) -> Vec<u8> {
    let f = &p.profile;
    let mut out = vec![
        pair(f.rushing_power, f.rush_speed),
        pair(f.max_speed, f.hitting_power),
        f.face,
    ];
    match &p.role {
        Role::Quarterback(q) => out.extend([
            pair(q.pass_speed, q.pass_control),
            pair(q.pass_accuracy, q.avoid_pass_block),
        ]),
        Role::Skill(s) => out.push(pair(s.ball_control, s.receiving)),
        Role::Lineman => {}
        Role::Defender(d) => out.push(pair(d.pass_interceptions, d.quickness)),
        Role::Kicker(k) => out.push(pair(k.kicking_ability, k.avoid_kick_block)),
    }
    out
}

fn nibbles(w: &Writer<'_>, at: usize, h: u8, l: u8) -> Result<u8, LayoutError> {
    Ok(w.check(at, h.into(), 15)? << 4 | w.check(at, l.into(), 15)?)
}

fn sim_block(
    w: &Writer<'_>,
    at: usize,
    roster: &TeamRoster,
    team: TeamSim,
) -> Result<[u8; SIM_BLOCK], LayoutError> {
    let mut sim = [0u8; SIM_BLOCK];
    for (slot, p) in roster.0.iter().enumerate() {
        let wrong = || {
            w.fail(
                at,
                Problem::NotEncodable {
                    reason: format!("slot {slot} holds a player of another position class"),
                },
            )
        };
        if p.role.class() != class(slot) {
            return Err(wrong());
        }
        match &p.role {
            Role::Quarterback(q) => {
                sim[2 * slot] = nibbles(w, at, q.sim_rushing, q.sim_passing)?;
                sim[2 * slot + 1] = q.sim_pocket;
            }
            Role::Skill(s) => {
                sim[2 * slot] = nibbles(w, at, s.sim_rushing, s.sim_catching)?;
                sim[2 * slot + 1] = nibbles(w, at, s.sim_yards_per_catch, s.sim_targets)?;
            }
            Role::Lineman => {}
            Role::Defender(d) => {
                sim[SIM_PASS_RUSH + slot - FIRST_DEFENDER] = d.sim_pass_rush;
                sim[SIM_COVERAGE + slot - FIRST_DEFENDER] = d.sim_coverage;
            }
            Role::Kicker(k) => {
                let v = w.check(at, k.sim_kicking.into(), 15)?;
                if slot == KICKER {
                    sim[SIM_KICKING] |= v << 4;
                } else if slot == PUNTER {
                    sim[SIM_KICKING] |= v;
                }
            }
        }
    }
    debug_assert_eq!(SIM_PASS_RUSH, 2 * OFFENSE_SIM_SLOTS);
    debug_assert_eq!(SIM_COVERAGE, SIM_PASS_RUSH + DEFENDERS);
    sim[SIM_TEAM] = nibbles(w, at, team.rush_defense, team.pass_defense)?;
    Ok(sim)
}

/// Writes every roster: name pointers and heap (the rest of the heap is
/// left `0xFF`), attribute blocks and simulation blocks with their
/// pointer tables, laid out from the documented region starts.
pub(crate) fn encode(
    prg: &mut [u8],
    rosters: &[TeamRoster],
    team_sims: &[TeamSim],
) -> Result<(), LayoutError> {
    let mut w = Writer::new(prg, "player names");
    if rosters.len() != TEAM_COUNT || team_sims.len() != TEAM_COUNT {
        return Err(w.fail(
            TEAM_ROSTERS,
            Problem::NotEncodable {
                reason: format!("{TEAM_COUNT} teams expected"),
            },
        ));
    }
    let mut heap = NAME_HEAP;
    for (t, roster) in rosters.iter().enumerate() {
        if roster.0.len() != SLOTS {
            return Err(w.fail(
                TEAM_ROSTERS,
                Problem::NotEncodable {
                    reason: format!("team {t} needs {SLOTS} slots"),
                },
            ));
        }
        let first = NAMES_WINDOW
            .cpu_of(NAME_POINTERS + 2 * t * SLOTS)
            .expect("in window");
        w.word(TEAM_ROSTERS + 2 * t, first)?;
        for (s, p) in roster.0.iter().enumerate() {
            let record = encode_name(&p.profile).map_err(|e| w.fail(heap, e))?;
            if heap + record.len() > NAME_HEAP_END {
                return Err(w.fail(
                    heap,
                    Problem::Overflow {
                        needed: heap + record.len() - NAME_HEAP,
                        available: NAME_HEAP_END - NAME_HEAP,
                    },
                ));
            }
            let ptr = NAMES_WINDOW.cpu_of(heap).expect("heap in window");
            w.word(NAME_POINTERS + 2 * (t * SLOTS + s), ptr)?;
            w.put(heap, &record)?;
            heap += record.len();
        }
    }
    let end = NAMES_WINDOW.cpu_of(heap).expect("heap end in window");
    w.word(NAME_POINTERS + 2 * PLAYERS, end)?;
    w.put(heap, &vec![0xFF; NAME_HEAP_END - heap])?;
    let mut w = Writer::new(w.prg, "player attributes");
    for (t, roster) in rosters.iter().enumerate() {
        let block = ATTRIBUTE_DATA + ATTRIBUTE_BLOCK * t;
        let ptr = ATTRIBUTE_WINDOW.cpu_of(block).ok_or_else(|| {
            w.fail(
                block,
                Problem::Overflow {
                    needed: block,
                    available: ATTRIBUTE_WINDOW.len,
                },
            )
        })?;
        w.word(ATTRIBUTE_POINTERS + 2 * t, ptr)?;
        let mut at = block;
        for p in &roster.0 {
            let record = attribute_record(p);
            if i64::from(p.profile.face) > MAX_FACE {
                return Err(w.fail(
                    at + 2,
                    Problem::OutOfRange {
                        found: p.profile.face.into(),
                        max: 0xD4,
                    },
                ));
            }
            w.put(at, &record)?;
            at += record.len();
        }
    }
    let mut w = Writer::new(w.prg, "team simulation data");
    for (t, (roster, team)) in rosters.iter().zip(team_sims).enumerate() {
        let block = SIM_DATA + SIM_BLOCK * t;
        let ptr = SIM_WINDOW.cpu_of(block).expect("sim data in window");
        w.word(SIM_POINTERS + 2 * t, ptr)?;
        let sim = sim_block(&w, block, roster, *team)?;
        w.put(block, &sim)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_records_split_by_case_and_check_bcd() {
        let (jersey, first, last) = decode_name(b"\x47wen.d ORLO ZE").expect("decodes");
        assert_eq!(
            (jersey, first.as_str(), last.as_str()),
            (47, "wen.d ", "ORLO ZE")
        );
        assert_eq!(decode_name(b"\x4Aab CD"), Err(Problem::Bcd { byte: 0x4A }));
        assert!(matches!(decode_name(b"\x01abc"), Err(Problem::Name { .. })));
        assert!(matches!(
            decode_name(b"\x01abCd"),
            Err(Problem::Name { .. })
        ));
        assert!(matches!(
            decode_name(b"\x01ab-CD"),
            Err(Problem::Name { .. })
        ));
    }

    #[test]
    fn a_quarterback_record_decodes_nibble_by_nibble() {
        // Invented bytes, decoded by hand from the documented layout:
        // B0 = RP:hi RS:lo, B1 = MS:hi HP:lo, B2 = face, B3 = PS:hi PC:lo,
        // B4 = PA:hi APB:lo; sim = rush:hi pass:lo, then pocket.
        let mut prg = vec![0u8; 64];
        prg[..5].copy_from_slice(&[0x5B, 0x2E, 0x10, 0x4F, 0x93]);
        prg[8..14].copy_from_slice(b"\x07ty BO");
        let mut sim = [0u8; SIM_BLOCK];
        sim[0] = 0x6C;
        sim[1] = 0x81;
        let r = Reader::new(&prg, "test");
        let p = player(&r, (8, 14), 0, &sim, 0).expect("decodes");
        assert_eq!(p.profile.jersey, 7);
        assert_eq!(
            (p.profile.first_name.as_str(), p.profile.last_name.as_str()),
            ("ty ", "BO")
        );
        let v = |r: Rating| r.value();
        assert_eq!(v(p.profile.rushing_power), 38);
        assert_eq!(v(p.profile.rush_speed), 75);
        assert_eq!(v(p.profile.max_speed), 19);
        assert_eq!(v(p.profile.hitting_power), 94);
        assert_eq!(p.profile.face, 0x10);
        let Role::Quarterback(q) = &p.role else {
            panic!("a quarterback")
        };
        assert_eq!(
            (
                v(q.pass_speed),
                v(q.pass_control),
                v(q.pass_accuracy),
                v(q.avoid_pass_block)
            ),
            (31, 100, 63, 25)
        );
        assert_eq!((q.sim_rushing, q.sim_passing, q.sim_pocket), (6, 12, 0x81));
        assert_eq!(attribute_record(&p), prg[..5]);
    }

    #[test]
    fn defender_and_kicker_sim_come_from_their_shared_bytes() {
        let mut prg = vec![0u8; 32];
        prg[..4].copy_from_slice(&[0x00, 0x00, 0x00, 0xA2]);
        prg[16..19].copy_from_slice(b"\x99aZ");
        let mut sim = [0u8; SIM_BLOCK];
        sim[SIM_PASS_RUSH + 3] = 200;
        sim[SIM_COVERAGE + 3] = 17;
        sim[SIM_KICKING] = 0x4B;
        let r = Reader::new(&prg, "test");
        let d = player(&r, (16, 19), 0, &sim, FIRST_DEFENDER + 3).expect("defender");
        let Role::Defender(d) = d.role else {
            panic!("a defender")
        };
        assert_eq!(
            (d.pass_interceptions.value(), d.quickness.value()),
            (69, 19)
        );
        assert_eq!((d.sim_pass_rush, d.sim_coverage), (200, 17));
        let k = player(&r, (16, 19), 0, &sim, KICKER).expect("kicker");
        let p = player(&r, (16, 19), 0, &sim, PUNTER).expect("punter");
        let sim_of = |p: Player| match p.role {
            Role::Kicker(k) => k.sim_kicking,
            _ => panic!("a kicker"),
        };
        assert_eq!((sim_of(k), sim_of(p)), (4, 11));
    }
}
