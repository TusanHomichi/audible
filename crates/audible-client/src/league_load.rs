//! Content pack discovery and conversion from `audible-schema`'s mounted
//! [`audible_schema::mount::Mounted`] into dependency-free [`audible_core::LeagueData`].

use std::path::{Path, PathBuf};

use audible_core::{
    AllStarSlot, FormationSet, KitPalette, LeagueData, OffenseStyle, PlayMenuEntry, PlayerData,
    ScheduleGame, TeamData, TeamUniform,
};
use audible_schema::League;
use audible_schema::model::{BaseFormation, OffensePreference, Player, Role, Team};
use audible_schema::mount::{self, Mounted};
use kit_diag::SourceMap;
use kit_pack::loader::{Content, LoadOptions};

/// Loaded pack stack ready for [`audible_core::GameSession`] and [`audible_audio::AudioRouter`].
pub struct LoadedLeague {
    /// Dependency-free league snapshot + decoded CHR banks.
    pub league: LeagueData,
    /// Mounted `kit-pack` content for resolving pack audio overrides (`.nsf`, `.ogg`, `.wav`).
    pub content: Content,
    /// Ordered pack directory paths that were mounted.
    pub pack_paths: Vec<PathBuf>,
}

/// Discovers the default root pack directory (`packs/base` when installed, else
/// `packs/sandbox`), checking both the current directory and the workspace/exe parent.
#[must_use]
pub fn discover_default_pack() -> Option<PathBuf> {
    let candidates = [Path::new("packs/base"), Path::new("packs/sandbox")];
    for c in candidates {
        if c.join("mod.json").is_file() {
            return Some(c.to_path_buf());
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for rel in [
            "packs/base",
            "packs/sandbox",
            "../../packs/base",
            "../../packs/sandbox",
        ] {
            let p = dir.join(rel);
            if p.join("mod.json").is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Mounts `pack_paths` in load order (root first, overlays after) via
/// `audible-schema` and converts the validated league into [`LoadedLeague`].
///
/// # Errors
///
/// Returns a human-readable diagnostic string if any pack fails to open,
/// validate, or decode.
pub fn load_pack_stack(pack_paths: &[PathBuf]) -> Result<LoadedLeague, String> {
    if pack_paths.is_empty() {
        return Err("no content packs specified".to_owned());
    }
    let mut sources = SourceMap::new();
    let mut opened = Vec::with_capacity(pack_paths.len());
    for path in pack_paths {
        let pack = mount::open_dir(path, &mut sources)
            .map_err(|err| format!("{}: {err}", path.display()))?;
        opened.push(pack);
    }
    let pack_name = opened
        .first()
        .map_or_else(|| "Audible League".to_owned(), |p| p.manifest.name.clone());
    let refs: Vec<_> = opened.iter().collect();
    let mounted = mount::load(&refs, &LoadOptions::default(), &mut sources)
        .map_err(|err| err.render(&sources))?;
    let league = mounted_to_league_data(&mounted, pack_name);
    Ok(LoadedLeague {
        league,
        content: mounted.content,
        pack_paths: pack_paths.to_vec(),
    })
}

/// Converts a mounted [`Mounted`] pack into dependency-free [`LeagueData`].
#[must_use]
pub fn mounted_to_league_data(mounted: &Mounted, pack_name: String) -> LeagueData {
    league_to_data(&mounted.league, mounted.chr.clone(), pack_name)
}

/// Converts a decoded [`League`] and 16-bank CHR image into [`LeagueData`].
#[must_use]
pub fn league_to_data(league: &League, chr_banks: Vec<u8>, pack_name: String) -> LeagueData {
    let teams = league
        .teams
        .iter()
        .enumerate()
        .map(|(idx, t)| convert_team(idx, t, &league.rosters[idx].0, league.playbooks[idx]))
        .collect();

    let mut plays = Vec::with_capacity(64);
    for (slot, options) in league.plays.menu.iter().enumerate() {
        let is_pass = slot >= 4;
        for opt in options {
            plays.push(PlayMenuEntry {
                name: opt.name.clone(),
                formation: opt.formation,
                is_pass,
            });
        }
    }

    let schedule = league
        .schedule
        .iter()
        .map(|week| {
            week.iter()
                .map(|g| ScheduleGame {
                    away: g.away,
                    home: g.home,
                })
                .collect()
        })
        .collect();

    let all_stars = [
        league
            .all_stars
            .first()
            .map(|c| {
                c.iter()
                    .map(|p| AllStarSlot {
                        team: p.team,
                        slot: p.slot,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        league
            .all_stars
            .get(1)
            .map(|c| {
                c.iter()
                    .map(|p| AllStarSlot {
                        team: p.team,
                        slot: p.slot,
                    })
                    .collect()
            })
            .unwrap_or_default(),
    ];

    // Standard NES cartridge quarter_length=5 corresponds to 5:00 (300s);
    // sandbox uses 4 -> 4:00 (240s). Scale directly in minutes.
    let quarter_seconds = u16::from(league.season.quarter_length.max(1)) * 60;

    LeagueData {
        pack_name,
        year: league.season.year,
        quarter_seconds,
        clock_rate: league.season.clock_rate,
        teams,
        plays,
        schedule,
        all_stars,
        chr_banks,
    }
}

fn convert_team(idx: usize, team: &Team, roster: &[Player], playbook: [u8; 8]) -> TeamData {
    let conf = u8::from(idx >= 14);
    let conf_letter = if conf == 0 { 'A' } else { 'N' };
    let conf_num = (idx % 14) + 1;
    TeamData {
        id: idx as u8,
        code: format!("{conf_letter}{conf_num:02}"),
        name: format!("CONF {conf_letter} #{conf_num:02}"),
        conference: conf,
        offense_style: match team.offense_preference {
            OffensePreference::LeanRun => OffenseStyle::LeanRun,
            OffensePreference::HeavyRun => OffenseStyle::HeavyRun,
            OffensePreference::LeanPass => OffenseStyle::LeanPass,
            OffensePreference::HeavyPass => OffenseStyle::HeavyPass,
        },
        base_formation: match team.base_formation {
            BaseFormation::TwoWide => FormationSet::TwoWide,
            BaseFormation::FourWide => FormationSet::FourWide,
            BaseFormation::ThreeWide => FormationSet::ThreeWide,
        },
        kick_returner: team.kick_returner,
        punt_returner: team.punt_returner,
        uniform: TeamUniform {
            home: KitPalette {
                pants: team.uniform.home.pants,
                skin: team.uniform.home.skin,
                jersey: team.uniform.home.jersey,
            },
            away: KitPalette {
                pants: team.uniform.away.pants,
                skin: team.uniform.away.skin,
                jersey: team.uniform.away.jersey,
            },
        },
        playbook,
        roster: roster.iter().map(convert_player).collect(),
    }
}

fn convert_player(p: &Player) -> PlayerData {
    let mut out = PlayerData {
        first_name: p.profile.first_name.clone(),
        last_name: p.profile.last_name.clone(),
        jersey: p.profile.jersey,
        rush_speed: p.profile.rush_speed.value(),
        rushing_power: p.profile.rushing_power.value(),
        max_speed: p.profile.max_speed.value(),
        hitting_power: p.profile.hitting_power.value(),
        pass_speed: 44,
        pass_control: 44,
        pass_accuracy: 44,
        avoid_pass_block: 44,
        ball_control: 50,
        receiving: 50,
        pass_interceptions: 44,
        quickness: 44,
        kicking_ability: 44,
        avoid_kick_block: 44,
    };
    match &p.role {
        Role::Quarterback(r) => {
            out.pass_speed = r.pass_speed.value();
            out.pass_control = r.pass_control.value();
            out.pass_accuracy = r.pass_accuracy.value();
            out.avoid_pass_block = r.avoid_pass_block.value();
        }
        Role::Skill(r) => {
            out.ball_control = r.ball_control.value();
            out.receiving = r.receiving.value();
        }
        Role::Lineman => {}
        Role::Defender(r) => {
            out.pass_interceptions = r.pass_interceptions.value();
            out.quickness = r.quickness.value();
        }
        Role::Kicker(r) => {
            out.kicking_ability = r.kicking_ability.value();
            out.avoid_kick_block = r.avoid_kick_block.value();
        }
    }
    out
}
