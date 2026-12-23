//! Dependency-free league, team, roster, play, schedule, and CHR data fed into
//! [`crate::game::GameSession`].
//!
//! `audible-core` stays dependency-free so oracle verification and deterministic
//! simulation have no external crate coupling. Callers such as `audible-client`
//! populate [`LeagueData`] from a mounted `audible-schema` pack (`packs/base/`
//! or `packs/sandbox/`).

/// Number of teams in a standard Audible league.
pub const LEAGUE_TEAMS: usize = 28;

/// Number of roster slots per team.
pub const ROSTER_SLOTS: usize = 30;

/// Position labels for all 30 roster slots in cartridge order.
pub const POSITION_LABELS: [&str; ROSTER_SLOTS] = [
    "QB1", "QB2", "RB1", "RB2", "RB3", "RB4", "WR1", "WR2", "WR3", "WR4", "TE1", "TE2", "C", "LG",
    "RG", "LT", "RT", "RE", "NT", "LE", "ROLB", "RILB", "LILB", "LOLB", "RCB", "LCB", "FS", "SS",
    "K", "P",
];

/// NES 2C02 palette indices (`0..=0x3F`) for one uniform kit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KitPalette {
    /// Pants palette index.
    pub pants: u8,
    /// Skin palette index.
    pub skin: u8,
    /// Jersey / helmet primary palette index.
    pub jersey: u8,
}

/// Home and away in-game uniforms for a team.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TeamUniform {
    /// Home kit colors.
    pub home: KitPalette,
    /// Away kit colors.
    pub away: KitPalette,
}

/// Computer offensive run/pass tendency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffenseStyle {
    /// Slight rushing bias.
    LeanRun,
    /// Heavy rushing bias.
    HeavyRun,
    /// Slight passing bias.
    LeanPass,
    /// Heavy passing bias.
    HeavyPass,
}

impl OffenseStyle {
    /// Short display label for the team select / team data screens.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::LeanRun => "LEAN RUN",
            Self::HeavyRun => "HEAVY RUN",
            Self::LeanPass => "LEAN PASS",
            Self::HeavyPass => "HEAVY PASS",
        }
    }

    /// Pass probability out of 100 used by CPU play calling.
    #[must_use]
    pub const fn pass_bias_pct(self) -> u8 {
        match self {
            Self::HeavyRun => 30,
            Self::LeanRun => 44,
            Self::LeanPass => 58,
            Self::HeavyPass => 72,
        }
    }
}

/// Team base offensive personnel set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormationSet {
    /// Two backs, two receivers, one tight end.
    TwoWide,
    /// One back, four receivers.
    FourWide,
    /// One back, three receivers, one tight end.
    ThreeWide,
}

impl FormationSet {
    /// Short display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::TwoWide => "2WR 2RB 1TE",
            Self::FourWide => "4WR 1RB",
            Self::ThreeWide => "3WR 1RB 1TE",
        }
    }
}

/// One player on a team's 30-slot roster, flattened with all ratings on the
/// authentic 16-step ladder (`6..=100`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerData {
    /// Lowercase first name.
    pub first_name: String,
    /// Uppercase last name.
    pub last_name: String,
    /// Jersey number (`0..=99`).
    pub jersey: u8,
    /// Rushing speed (`6..=100`).
    pub rush_speed: u8,
    /// Rushing power (`6..=100`).
    pub rushing_power: u8,
    /// Maximum speed (`6..=100`).
    pub max_speed: u8,
    /// Hitting power (`6..=100`).
    pub hitting_power: u8,
    /// Passing speed (`6..=100`, QB).
    pub pass_speed: u8,
    /// Pass control (`6..=100`, QB).
    pub pass_control: u8,
    /// Passing accuracy (`6..=100`, QB).
    pub pass_accuracy: u8,
    /// Avoid pass block (`6..=100`, QB).
    pub avoid_pass_block: u8,
    /// Ball control (`6..=100`, skill).
    pub ball_control: u8,
    /// Receiving (`6..=100`, skill).
    pub receiving: u8,
    /// Pass interceptions (`6..=100`, defense).
    pub pass_interceptions: u8,
    /// Quickness (`6..=100`, defense).
    pub quickness: u8,
    /// Kicking ability (`6..=100`, K/P).
    pub kicking_ability: u8,
    /// Avoid kick block (`6..=100`, K/P).
    pub avoid_kick_block: u8,
}

impl PlayerData {
    /// Short HUD display label such as `"#12 SMITH"`.
    #[must_use]
    pub fn short_label(&self) -> String {
        if self.last_name.is_empty() {
            format!("#{:02}", self.jersey)
        } else {
            format!("#{:02} {}", self.jersey, self.last_name)
        }
    }

    /// Full uppercase display name (`"J. SMITH"`).
    #[must_use]
    pub fn display_name(&self) -> String {
        let initial = self
            .first_name
            .chars()
            .next()
            .map(|c| c.to_ascii_uppercase());
        match initial {
            Some(ch) if !self.last_name.is_empty() => format!("{ch}. {}", self.last_name),
            _ if !self.last_name.is_empty() => self.last_name.clone(),
            _ => format!("PLAYER {:02}", self.jersey),
        }
    }
}

/// One team in the league.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamData {
    /// Zero-based team index (`0..28`).
    pub id: u8,
    /// Three-letter scoreboard abbreviation (e.g. `"C01"`).
    pub code: String,
    /// Display name (e.g. `"CONF A TEAM 01"`).
    pub name: String,
    /// Conference index (`0` or `1`).
    pub conference: u8,
    /// Computer run/pass preference.
    pub offense_style: OffenseStyle,
    /// Base offensive personnel set.
    pub base_formation: FormationSet,
    /// Kick returner roster slot (`0..=15`).
    pub kick_returner: u8,
    /// Punt returner roster slot (`0..=15`).
    pub punt_returner: u8,
    /// Home and away NES uniform palettes.
    pub uniform: TeamUniform,
    /// Playbook: 8 slot choices (`0..=7`), slots `0..4` run and `4..8` pass.
    pub playbook: [u8; 8],
    /// 30-slot roster in cartridge position order.
    pub roster: Vec<PlayerData>,
}

impl TeamData {
    /// Returns the player at `slot`, falling back safely to slot 0 if out of range.
    #[must_use]
    pub fn player(&self, slot: usize) -> &PlayerData {
        self.roster
            .get(slot)
            .or_else(|| self.roster.first())
            .expect("team roster is non-empty")
    }
}

/// One play from the 8 × 8 menu (`plays.json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayMenuEntry {
    /// Uppercase menu name (e.g. `"PRO T POWER"`).
    pub name: String,
    /// Formation id (`0x04..=0x15`).
    pub formation: u8,
    /// `false` for run slots (`0..4`), `true` for pass slots (`4..8`).
    pub is_pass: bool,
    /// Primary offensive skill actor index (`0 = QB1`, `1 = RB1`, `2 = RB2`,
    /// `3 = WR1`, `4 = WR2`, `5 = TE1`) that receives the handoff on run plays.
    pub run_carrier_actor: u8,
}

impl PlayMenuEntry {
    /// Maps [`Self::run_carrier_actor`] to its 30-slot roster index (`0..30`).
    #[must_use]
    pub const fn run_carrier_roster_slot(&self) -> usize {
        match self.run_carrier_actor {
            0 => 0,
            2 => 3,
            3 => 6,
            4 => 7,
            5 => 10,
            _ => 2,
        }
    }
}

/// One scheduled season matchup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleGame {
    /// Visiting team index (`0..28`).
    pub away: u8,
    /// Home team index (`0..28`).
    pub home: u8,
}

/// One conference all-star roster pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllStarSlot {
    /// Team index (`0..28`).
    pub team: u8,
    /// Roster slot (`0..30`).
    pub slot: u8,
}

/// Complete league snapshot plus decoded 16-bank NES CHR ROM (`128 KiB`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeagueData {
    /// Pack display label (e.g. `"Base"` or `"Audible Sandbox League"`).
    pub pack_name: String,
    /// Season year from `season.json`.
    pub year: u16,
    /// Quarter duration in game-clock seconds (standard NES default: `300` = 5:00).
    pub quarter_seconds: u16,
    /// Clock ticks per game-clock second (`season.json` `clock_rate`).
    pub clock_rate: u8,
    /// All 28 teams.
    pub teams: Vec<TeamData>,
    /// All 64 menu plays (`slot * 8 + option`).
    pub plays: Vec<PlayMenuEntry>,
    /// 17 weeks of scheduled games.
    pub schedule: Vec<Vec<ScheduleGame>>,
    /// Conference 0 and Conference 1 all-star picks (30 entries each).
    pub all_stars: [Vec<AllStarSlot>; 2],
    /// Decoded 16 × 8 KiB NES CHR tile banks (`131,072` bytes when mounted).
    pub chr_banks: Vec<u8>,
    /// Optional retail presentation assets loaded from `packs/base/retail/presentation.json`.
    pub retail: Option<crate::retail::RetailPresentation>,
}

impl LeagueData {
    /// Looks up the [`PlayMenuEntry`] for `team_id`'s playbook slot `slot` (`0..8`).
    #[must_use]
    pub fn team_play(&self, team_id: usize, slot: usize) -> PlayMenuEntry {
        let slot = slot % 8;
        let option = self
            .teams
            .get(team_id)
            .map_or(0, |t| usize::from(t.playbook[slot] % 8));
        let idx = slot * 8 + option;
        self.plays.get(idx).cloned().unwrap_or_else(|| {
            let is_pass = slot >= 4;
            PlayMenuEntry {
                name: if is_pass {
                    format!("PASS PLAY {}", slot - 3)
                } else {
                    format!("RUN PLAY {}", slot + 1)
                },
                formation: 5,
                is_pass,
                run_carrier_actor: 1,
            }
        })
    }

    /// Constructs a synthetic Conference 0 or Conference 1 All-Star [`TeamData`]
    /// from `all_stars[conf]`.
    #[must_use]
    pub fn build_all_star_team(&self, conf: usize) -> TeamData {
        let conf = conf.min(1);
        let picks = &self.all_stars[conf];
        let mut roster = Vec::with_capacity(ROSTER_SLOTS);
        for slot in 0..ROSTER_SLOTS {
            let player = picks
                .get(slot)
                .and_then(|pick| {
                    self.teams
                        .get(usize::from(pick.team))
                        .and_then(|t| t.roster.get(usize::from(pick.slot)))
                })
                .or_else(|| self.teams.first().and_then(|t| t.roster.get(slot)))
                .cloned()
                .unwrap_or_else(|| default_player(slot));
            roster.push(player);
        }
        let (default_code, default_name, jersey, pants) = if conf == 0 {
            ("C1S", "CONF 1 STARS", 0x16, 0x30)
        } else {
            ("C2S", "CONF 2 STARS", 0x12, 0x30)
        };
        let code = self
            .retail
            .as_ref()
            .and_then(|r| r.team_abbrs.get(LEAGUE_TEAMS + conf))
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| default_code.to_owned());
        let name = self
            .retail
            .as_ref()
            .and_then(|r| r.team_mascots.get(LEAGUE_TEAMS + conf))
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| default_name.to_owned());
        TeamData {
            id: (LEAGUE_TEAMS + conf) as u8,
            code,
            name,
            conference: conf as u8,
            offense_style: OffenseStyle::LeanPass,
            base_formation: FormationSet::TwoWide,
            kick_returner: 2,
            punt_returner: 6,
            uniform: TeamUniform {
                home: KitPalette {
                    pants,
                    skin: 0x27,
                    jersey,
                },
                away: KitPalette {
                    pants: jersey,
                    skin: 0x27,
                    jersey: 0x30,
                },
            },
            playbook: [0, 1, 2, 3, 4, 5, 6, 7],
            roster,
        }
    }

    /// Builds a clean-room minimal fallback league for unit tests and offline runs.
    #[must_use]
    pub fn minimal_default() -> Self {
        let palette_pairs: [(u8, u8); 7] = [
            (0x12, 0x30),
            (0x16, 0x28),
            (0x1A, 0x30),
            (0x14, 0x27),
            (0x11, 0x21),
            (0x17, 0x30),
            (0x02, 0x28),
        ];
        let mut teams = Vec::with_capacity(LEAGUE_TEAMS);
        for id in 0..LEAGUE_TEAMS {
            let (jersey, pants) = palette_pairs[id % palette_pairs.len()];
            let conf = u8::from(id >= 14);
            let roster = (0..ROSTER_SLOTS).map(default_player).collect();
            teams.push(TeamData {
                id: id as u8,
                code: format!("T{:02}", id + 1),
                name: format!("CLUB {:02}", id + 1),
                conference: conf,
                offense_style: match id % 4 {
                    0 => OffenseStyle::LeanRun,
                    1 => OffenseStyle::HeavyRun,
                    2 => OffenseStyle::LeanPass,
                    _ => OffenseStyle::HeavyPass,
                },
                base_formation: match id % 3 {
                    0 => FormationSet::TwoWide,
                    1 => FormationSet::ThreeWide,
                    _ => FormationSet::FourWide,
                },
                kick_returner: 2,
                punt_returner: 6,
                uniform: TeamUniform {
                    home: KitPalette {
                        pants,
                        skin: 0x27,
                        jersey,
                    },
                    away: KitPalette {
                        pants: jersey,
                        skin: 0x27,
                        jersey: 0x30,
                    },
                },
                playbook: [0, 1, 2, 3, 0, 1, 2, 3],
                roster,
            });
        }
        let run_names = [
            "POWER DIVE",
            "OFF TACKLE",
            "SWEEP RIGHT",
            "DRAW MIDDLE",
            "COUNTER LEFT",
            "TOSS PITCH",
            "QB SNEAK",
            "TRAP RUN",
        ];
        let pass_names = [
            "PRO SLANT",
            "CURL FLAT",
            "DEEP POST",
            "SCREEN PASS",
            "PLAY ACTION",
            "CROSS ROUTE",
            "CORNER FADE",
            "HAIL MARY",
        ];
        let mut plays = Vec::with_capacity(64);
        for slot in 0..8 {
            let is_pass = slot >= 4;
            for opt in 0..8 {
                let name = if is_pass {
                    pass_names[(slot - 4 + opt) % pass_names.len()]
                } else {
                    run_names[(slot + opt) % run_names.len()]
                };
                plays.push(PlayMenuEntry {
                    name: name.to_owned(),
                    formation: 5 + (slot as u8 % 4),
                    is_pass,
                    run_carrier_actor: 1,
                });
            }
        }
        let mut schedule = Vec::with_capacity(17);
        for week in 0..17 {
            let mut games = Vec::with_capacity(14);
            for g in 0..14 {
                let away = ((g * 2 + week) % LEAGUE_TEAMS) as u8;
                let home = ((g * 2 + 1 + week) % LEAGUE_TEAMS) as u8;
                games.push(ScheduleGame { away, home });
            }
            schedule.push(games);
        }
        let all_stars = [
            (0..ROSTER_SLOTS)
                .map(|slot| AllStarSlot {
                    team: (slot % 14) as u8,
                    slot: slot as u8,
                })
                .collect(),
            (0..ROSTER_SLOTS)
                .map(|slot| AllStarSlot {
                    team: (14 + (slot % 14)) as u8,
                    slot: slot as u8,
                })
                .collect(),
        ];
        Self {
            pack_name: "Audible Minimal League".to_owned(),
            year: 2026,
            quarter_seconds: 300,
            clock_rate: 16,
            teams,
            plays,
            schedule,
            all_stars,
            chr_banks: Vec::new(),
            retail: None,
        }
    }
}

fn default_player(slot: usize) -> PlayerData {
    PlayerData {
        first_name: "a.".to_owned(),
        last_name: POSITION_LABELS[slot % ROSTER_SLOTS].to_owned(),
        jersey: ((slot * 3 + 7) % 99) as u8,
        rush_speed: 50,
        rushing_power: 50,
        max_speed: 56,
        hitting_power: 50,
        pass_speed: 56,
        pass_control: 56,
        pass_accuracy: 56,
        avoid_pass_block: 50,
        ball_control: 56,
        receiving: 56,
        pass_interceptions: 50,
        quickness: 50,
        kicking_ability: 56,
        avoid_kick_block: 50,
    }
}
