//! The generator of `packs/sandbox/`: an original fictional league built
//! from a seeded PRNG, invented syllables and invented play names. It
//! holds no cartridge data; the freshness test keeps the committed pack
//! equal to what this produces.

use audible_importer::pack::Manifest;
use audible_schema::League;
use audible_schema::chr::{BANK, SHEET_HEIGHT, SHEET_WIDTH, pixels_to_bank};
use audible_schema::model::{
    AllStarPick, BaseFormation, Call, CutsceneUniform, DefenderRatings, Game, KickerRatings, Kit,
    MenuPlay, OffensePreference, Player, Plays, Profile, QuarterbackRatings, Role, ScriptEntry,
    Season, SkillRatings, Team, TeamRoster, Uniform,
};
use audible_schema::position::{PositionClass, SLOT_LABELS, SLOTS};
use audible_schema::rating::Rating;
use audible_schema::rules::TEAM_COUNT;
use std::collections::{BTreeMap, BTreeSet};

/// SplitMix64: small, seeded, stable across platforms.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `lo..=hi`.
    pub fn range(&mut self, lo: u8, hi: u8) -> u8 {
        let span = u64::from(hi - lo) + 1;
        lo + u8::try_from(self.next() % span).expect("in range")
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[usize::try_from(self.next() % items.len() as u64).expect("small")]
    }
}

pub const SEED: u64 = 0x5A4E_D80C_2026_0001;
const OFFENSE_SCRIPTS: u16 = 24;
const DEFENSE_SCRIPTS: u16 = 16;

const ONSETS: [&str; 14] = [
    "b", "d", "k", "l", "m", "n", "r", "s", "t", "v", "z", "dr", "kr", "th",
];
/// Clusters English words do not start syllables with: every name holds
/// one, which keeps names from spelling ordinary (or unfortunate) words.
const CLUSTERS: [&str; 6] = ["zh", "kv", "vr", "zv", "tl", "dv"];
const VOWELS: [&str; 5] = ["a", "e", "i", "o", "u"];
const CODAS: [&str; 6] = ["", "", "", "n", "r", "k"];

fn syllable(rng: &mut Rng, onsets: &[&str]) -> String {
    format!(
        "{}{}{}",
        rng.pick(onsets),
        rng.pick(&VOWELS),
        rng.pick(&CODAS)
    )
}

/// One cluster syllable, alone or beside one plain syllable.
fn word(rng: &mut Rng, alone: bool) -> String {
    let rare = syllable(rng, &CLUSTERS);
    if alone {
        return rare;
    }
    let plain = syllable(rng, &ONSETS);
    if rng.range(0, 1) == 0 {
        rare + &plain
    } else {
        plain + &rare
    }
}

fn rating(rng: &mut Rng, lo: u8, hi: u8) -> Rating {
    Rating::from_nibble(rng.range(lo, hi)).expect("a nibble")
}

fn jersey(rng: &mut Rng, slot: usize, used: &mut BTreeSet<u8>) -> u8 {
    let ranges: &[(u8, u8)] = match SLOT_LABELS[slot] {
        "QB1" | "QB2" | "K" | "P" => &[(1, 19)],
        l if l.starts_with("RB") => &[(20, 49)],
        l if l.starts_with("WR") => &[(80, 89), (10, 19)],
        l if l.starts_with("TE") => &[(80, 89)],
        "C" | "LG" | "RG" | "LT" | "RT" => &[(50, 79)],
        "RE" | "NT" | "LE" => &[(60, 79), (90, 99)],
        l if l.ends_with("LB") => &[(50, 59), (90, 99)],
        _ => &[(20, 49)],
    };
    loop {
        let (lo, hi) = *rng.pick(ranges);
        let n = rng.range(lo, hi);
        if used.insert(n) {
            return n;
        }
    }
}

fn player(
    rng: &mut Rng,
    slot: usize,
    used_jerseys: &mut BTreeSet<u8>,
    names: &mut BTreeSet<String>,
) -> Player {
    let (first_name, last_name) = loop {
        let alone = rng.range(0, 1) == 0;
        let first = word(rng, alone);
        let last = word(rng, false).to_ascii_uppercase();
        // Four letters or more, so no name is a two- or three-letter code;
        // short enough to keep the name heap within its budget.
        if (4..=5).contains(&first.len())
            && (4..=7).contains(&last.len())
            && names.insert(format!("{first} {last}"))
        {
            break (first, last);
        }
    };
    let class = PositionClass::of_slot(slot).expect("a roster slot");
    let (base, role) = match class {
        PositionClass::Quarterback => (
            [(3, 7), (2, 6), (4, 8), (2, 6)],
            Role::Quarterback(QuarterbackRatings {
                pass_speed: rating(rng, 6, 13),
                pass_control: rating(rng, 6, 13),
                pass_accuracy: rating(rng, 6, 13),
                avoid_pass_block: rating(rng, 4, 12),
                sim_rushing: rng.range(0, 8),
                sim_passing: rng.range(4, 15),
                sim_pocket: rng.range(10, 90),
            }),
        ),
        PositionClass::Skill => (
            [(5, 12), (4, 12), (5, 12), (3, 9)],
            Role::Skill(SkillRatings {
                ball_control: rating(rng, 5, 13),
                receiving: rating(rng, 4, 13),
                sim_rushing: rng.range(0, 15),
                sim_catching: rng.range(0, 15),
                sim_yards_per_catch: rng.range(0, 15),
                sim_targets: rng.range(0, 15),
            }),
        ),
        PositionClass::Lineman => ([(1, 5), (5, 12), (1, 5), (5, 12)], Role::Lineman),
        PositionClass::Defender => (
            [(3, 10), (4, 12), (3, 10), (5, 13)],
            Role::Defender(DefenderRatings {
                pass_interceptions: rating(rng, 2, 12),
                quickness: rating(rng, 4, 12),
                sim_pass_rush: rng.range(0, 120),
                sim_coverage: rng.range(0, 120),
            }),
        ),
        PositionClass::Kicker => (
            [(1, 5), (1, 5), (1, 5), (1, 5)],
            Role::Kicker(KickerRatings {
                kicking_ability: rating(rng, 5, 13),
                avoid_kick_block: rating(rng, 5, 13),
                sim_kicking: rng.range(2, 13),
            }),
        ),
    };
    let profile = Profile {
        first_name,
        last_name,
        jersey: jersey(rng, slot, used_jerseys),
        face: rng.range(0, 0xD4),
        rush_speed: rating(rng, base[0].0, base[0].1),
        rushing_power: rating(rng, base[1].0, base[1].1),
        max_speed: rating(rng, base[2].0, base[2].1),
        hitting_power: rating(rng, base[3].0, base[3].1),
    };
    Player { profile, role }
}

/// NES palette indices that render as distinct colors.
const COLORS: [u8; 20] = [
    0x01, 0x02, 0x05, 0x06, 0x09, 0x0A, 0x0F, 0x11, 0x12, 0x15, 0x16, 0x19, 0x1A, 0x21, 0x22, 0x26,
    0x27, 0x29, 0x2A, 0x30,
];
const SKIN: [u8; 4] = [0x07, 0x17, 0x27, 0x37];

fn team(rng: &mut Rng) -> Team {
    let jersey = *rng.pick(&COLORS);
    let pants = *rng.pick(&COLORS);
    let skin = *rng.pick(&SKIN);
    let trim = *rng.pick(&COLORS);
    let formation = match rng.range(0, 5) {
        0 => BaseFormation::FourWide,
        1 => BaseFormation::ThreeWide,
        _ => BaseFormation::TwoWide,
    };
    Team {
        offense_preference: *rng.pick(&OffensePreference::ALL),
        base_formation: formation,
        kick_returner: rng.range(2, 9),
        punt_returner: rng.range(2, 9),
        sim_rush_defense: rng.range(2, 13),
        sim_pass_defense: rng.range(2, 13),
        uniform: Uniform {
            home: Kit {
                pants,
                skin,
                jersey,
            },
            away: Kit {
                pants,
                skin,
                jersey: 0x30,
            },
            extra: [0; 4],
        },
        cutscene_uniform: CutsceneUniform {
            colors: [jersey, pants, trim, 0x30],
            extra: [0; 4],
        },
        division_champ_colors: [0x0F, jersey, trim, pants, 0x30],
        conference_champ_colors: [jersey, trim, jersey, 0x30],
    }
}

const PLACES: [&str; 16] = [
    "ANVIL", "CINDER", "FERN", "GRANITE", "HARBOR", "KESTREL", "LANTERN", "MESA", "QUARRY",
    "TUNDRA", "WILLOW", "EMBER", "FJORD", "OSPREY", "PRAIRIE", "SUMMIT",
];
const RUNS: [&str; 8] = [
    "DIVE", "TOSS", "TRAP", "DRAW", "SWEEP", "OPTION", "COUNTER", "WEDGE",
];
const PASSES: [&str; 8] = [
    "POST", "CURL", "SLANT", "FADE", "SCREEN", "CROSS", "FLOOD", "WHEEL",
];

fn plays(rng: &mut Rng) -> Plays {
    let mut names = BTreeSet::new();
    let mut menu = Vec::new();
    for slot in 0..8u16 {
        let actions = if slot < 4 { &RUNS } else { &PASSES };
        let mut options = Vec::new();
        for option in 0..8u16 {
            let name = loop {
                let n = format!("{} {}", rng.pick(&PLACES), actions[usize::from(option)]);
                if names.insert(n.clone()) {
                    break n;
                }
            };
            let index = slot * 8 + option;
            let calls = std::array::from_fn(|c| {
                let c = u16::try_from(c).expect("eight calls");
                Call {
                    offense: (index * 3 + c) % OFFENSE_SCRIPTS,
                    defense: (index + c * 5) % DEFENSE_SCRIPTS,
                }
            });
            let formation = if slot < 4 {
                rng.range(4, 12)
            } else {
                rng.range(10, 21)
            };
            options.push(MenuPlay {
                name,
                formation,
                calls,
            });
        }
        menu.push(options);
    }
    let pool = |n: u16| {
        (0..n)
            .map(|id| {
                (
                    id,
                    ScriptEntry {
                        cartridge_scripts: None,
                    },
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    Plays {
        menu,
        offense_scripts: pool(OFFENSE_SCRIPTS),
        defense_scripts: pool(DEFENSE_SCRIPTS),
    }
}

fn score(p: &Player) -> u32 {
    let r = |x: Rating| u32::from(x.nibble());
    let base = r(p.profile.rush_speed)
        + r(p.profile.rushing_power)
        + r(p.profile.max_speed)
        + r(p.profile.hitting_power);
    base + match &p.role {
        Role::Quarterback(q) => 2 * (r(q.pass_speed) + r(q.pass_control) + r(q.pass_accuracy)),
        Role::Skill(s) => 2 * (r(s.ball_control) + r(s.receiving)),
        Role::Lineman => 0,
        Role::Defender(d) => 2 * (r(d.pass_interceptions) + r(d.quickness)),
        Role::Kicker(k) => 4 * r(k.kicking_ability),
    }
}

/// Each conference's best player per slot.
fn all_stars(rosters: &[TeamRoster]) -> Vec<Vec<AllStarPick>> {
    let half = TEAM_COUNT / 2;
    (0..2)
        .map(|c| {
            (0..SLOTS)
                .map(|slot| {
                    let team = (c * half..(c + 1) * half)
                        .max_by_key(|&t| (score(&rosters[t].0[slot]), std::cmp::Reverse(t)))
                        .expect("teams");
                    AllStarPick {
                        team: u8::try_from(team).expect("team"),
                        slot: u8::try_from(slot).expect("slot"),
                    }
                })
                .collect()
        })
        .collect()
}

/// Sixteen rounds of the circle method (every pair at most once), laid
/// over seventeen weeks so each team has one bye: three full weeks, then
/// thirteen rounds that each lend one game to a final week; the lent games
/// are pairwise disjoint, so their 26 teams rest in the week they lent
/// from and the remaining two rest in the final week.
fn schedule() -> Vec<Vec<Game>> {
    let n = u8::try_from(TEAM_COUNT).expect("teams");
    let rounds: Vec<Vec<(u8, u8)>> = (0..n - 1)
        .map(|r| {
            let mut games = vec![(n - 1, r)];
            games.extend((1..n / 2).map(|i| ((r + i) % (n - 1), (r + n - 1 - i) % (n - 1))));
            games
        })
        .take(16)
        .collect();
    fn lend(rounds: &[Vec<(u8, u8)>], used: &mut BTreeSet<u8>, out: &mut Vec<usize>) -> bool {
        let Some(round) = rounds.get(out.len()) else {
            return true;
        };
        for (i, (a, b)) in round.iter().enumerate() {
            if !used.contains(a) && !used.contains(b) {
                used.extend([*a, *b]);
                out.push(i);
                if lend(rounds, used, out) {
                    return true;
                }
                out.pop();
                used.remove(a);
                used.remove(b);
            }
        }
        false
    }
    let mut lent = Vec::new();
    assert!(
        lend(&rounds[3..], &mut BTreeSet::new(), &mut lent),
        "a disjoint set of lent games exists"
    );
    let game = |r: usize, (a, b): (u8, u8)| {
        if (r + usize::from(a) + usize::from(b)).is_multiple_of(2) {
            Game { away: a, home: b }
        } else {
            Game { away: b, home: a }
        }
    };
    let mut weeks: Vec<Vec<Game>> = Vec::new();
    let mut last = Vec::new();
    for (r, round) in rounds.iter().enumerate() {
        let keep: Vec<Game> = round
            .iter()
            .enumerate()
            .filter_map(|(i, g)| {
                if r >= 3 && lent[r - 3] == i {
                    last.push(game(r, *g));
                    None
                } else {
                    Some(game(r, *g))
                }
            })
            .collect();
        weeks.push(keep);
    }
    weeks.insert(9, last);
    weeks
}

fn season() -> Season {
    Season {
        year: 2026,
        quarter_length: 4,
        clock_rate: 16,
        computer_boost: (0..17u8)
            .map(|w| std::array::from_fn(|c| (w / 3 + u8::try_from(c).expect("five")).min(9)))
            .collect(),
    }
}

/// The sandbox league.
pub fn league() -> League {
    let mut rng = Rng::new(SEED);
    let teams: Vec<Team> = (0..TEAM_COUNT).map(|_| team(&mut rng)).collect();
    let mut names = BTreeSet::new();
    let rosters: Vec<TeamRoster> = (0..TEAM_COUNT)
        .map(|_| {
            let mut used = BTreeSet::new();
            TeamRoster(
                (0..SLOTS)
                    .map(|s| player(&mut rng, s, &mut used, &mut names))
                    .collect(),
            )
        })
        .collect();
    let playbooks = (0..TEAM_COUNT)
        .map(|_| std::array::from_fn(|_| rng.range(0, 7)))
        .collect();
    let plays = plays(&mut rng);
    League {
        all_stars: all_stars(&rosters),
        teams,
        rosters,
        playbooks,
        plays,
        schedule: schedule(),
        season: season(),
    }
}

/// Sixteen placeholder banks: every tile a framed, numbered-by-pattern
/// block, so a sheet reads as a grid at a glance.
pub fn chr() -> Vec<u8> {
    let mut out = Vec::with_capacity(16 * BANK);
    for bank in 0..16usize {
        let mut pixels = vec![0u8; SHEET_WIDTH * SHEET_HEIGHT];
        for (i, px) in pixels.iter_mut().enumerate() {
            let (x, y) = (i % SHEET_WIDTH, i / SHEET_WIDTH);
            let tile = (y / 8) * (SHEET_WIDTH / 8) + x / 8;
            let (tx, ty) = (x % 8, y % 8);
            *px = if tx == 0 || ty == 0 {
                1
            } else if (tx + ty + tile + bank).is_multiple_of(7) {
                2
            } else if (2..6).contains(&tx)
                && (2..6).contains(&ty)
                && (tile + bank).is_multiple_of(3)
            {
                3
            } else {
                0
            };
        }
        out.extend(pixels_to_bank(&pixels));
    }
    out
}

/// The sandbox manifest.
pub fn manifest() -> Manifest {
    Manifest::try_new(
        "sandbox",
        "Audible Sandbox League",
        "0.1.0",
        kit_pack::PackKind::Sandbox,
    )
    .expect("built-in sandbox manifest is valid")
    .with_authors(vec!["Audible contributors".into()])
    .with_description(
        "An original fictional league (MIT) for building and testing without a cartridge.",
    )
}

/// Invented script addresses for every pool entry, so the sandbox league
/// can be written into a synthetic cartridge image.
pub fn with_synthetic_scripts(mut league: League) -> League {
    for (pool, base) in [
        (&mut league.plays.offense_scripts, 0xA000u16),
        (&mut league.plays.defense_scripts, 0xB000),
    ] {
        for (id, entry) in pool.iter_mut() {
            entry.cartridge_scripts = Some(std::array::from_fn(|k| {
                base + id * 32 + 2 * u16::try_from(k).expect("eleven")
            }));
        }
    }
    league
}
