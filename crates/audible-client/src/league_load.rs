//! Content pack discovery and conversion from `audible-schema`'s mounted
//! [`audible_schema::mount::Mounted`] into dependency-free [`audible_core::LeagueData`].

use std::path::{Path, PathBuf};

use audible_core::{
    AllStarSlot, FormationSet, KitPalette, LeagueData, OffenseStyle, PlayMenuEntry, PlayerData,
    RetailBlock4x4, RetailHelmet, RetailNsfTracks, RetailPalettes, RetailPresentation,
    ScheduleGame, TeamData, TeamUniform,
};
use audible_schema::model::{BaseFormation, OffensePreference, Player, Role, Team};
use audible_schema::mount::{self, Mounted};
use audible_schema::{AudibleExt, League, PRESENTATION};
use kit_pack::catalog::PackCatalog;
use kit_pack::discovery::ScanPath;
use kit_pack::loader::{Content, LoadOptions, StackFingerprint};
use kit_pack::resolver::{PlanStatus, ResolvedPlan};
use kit_pack::saves::{self, SavePlan};
use kit_pack::source::RelPath;
use serde::Deserialize;

/// Loaded pack stack ready for [`audible_core::GameSession`] and [`audible_audio::AudioRouter`].
pub struct LoadedLeague {
    /// Dependency-free league snapshot + decoded CHR banks.
    pub league: LeagueData,
    /// Mounted `kit-pack` content for resolving pack audio overrides (`.nsf`, `.ogg`, `.wav`).
    pub content: Content,
    /// Ordered pack directory paths that were mounted.
    pub pack_paths: Vec<PathBuf>,
    /// Save isolation decision (`Vanilla` vs `Profile { slug }`) computed with
    /// [`audible_schema::PRESENTATION`].
    pub save_plan: SavePlan,
    /// Deterministic SHA-256 fingerprint of the mounted pack stack.
    pub stack_fingerprint: StackFingerprint,
}

/// Scans `base_dir` for Audible's trusted root packs (`packs/base`,
/// `packs/sandbox`) and mod folder (`mods/`) via [`PackCatalog::scan_with_roots`].
#[must_use]
pub fn discover_pack_catalog_in(base_dir: &Path) -> PackCatalog<AudibleExt> {
    let root_places: Vec<ScanPath> = [base_dir.join("packs/base"), base_dir.join("packs/sandbox")]
        .into_iter()
        .filter_map(|p| ScanPath::optional_pack(&p))
        .collect();
    let mod_places = [ScanPath::Folder(base_dir.join("mods"))];
    PackCatalog::scan_with_roots(&root_places, &mod_places, &[])
}

/// Discovers Audible's default pack catalog, checking the current working
/// directory first, then the executable directory and its workspace parent.
#[must_use]
pub fn discover_default_catalog() -> PackCatalog<AudibleExt> {
    let cwd = discover_pack_catalog_in(Path::new("."));
    if cwd.default_root(None).is_some() || cwd.incomplete().is_some() || !cwd.found().is_empty() {
        return cwd;
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for base in [dir.to_path_buf(), dir.join("../..")] {
            let catalog = discover_pack_catalog_in(&base);
            if catalog.default_root(None).is_some()
                || catalog.incomplete().is_some()
                || !catalog.found().is_empty()
            {
                return catalog;
            }
        }
    }
    cwd
}

/// Discovers the default root pack directory (`packs/base` when installed, else
/// `packs/sandbox`), checking both the current directory and the workspace/exe parent.
#[must_use]
pub fn discover_default_pack() -> Option<PathBuf> {
    let catalog = discover_default_catalog();
    catalog
        .default_root(None)
        .and_then(|root| root.path.clone())
}

fn format_plan_failure(plan: &ResolvedPlan) -> String {
    let mut lines = Vec::new();
    for err in &plan.errors {
        lines.push(err.to_string());
    }
    for miss in &plan.missing {
        lines.push(miss.to_string());
    }
    for conflict in &plan.conflicts {
        lines.push(conflict.to_string());
    }
    for cycle in &plan.violations {
        let edges: Vec<String> = cycle.iter().map(ToString::to_string).collect();
        lines.push(format!("load order violation: {}", edges.join(", ")));
    }
    if lines.is_empty() {
        format!("pack load plan is not ready ({:?})", plan.status)
    } else {
        lines.join("\n")
    }
}

/// Mounts a resolved [`ResolvedPlan`] from `catalog` via `audible-schema`,
/// computing its save isolation [`SavePlan`] and deterministic
/// [`StackFingerprint`].
///
/// # Errors
///
/// Returns a human-readable diagnostic string if `plan` is not ready, mounting
/// or validation fails, or fingerprinting fails.
pub fn load_catalog_plan(
    catalog: &mut PackCatalog<AudibleExt>,
    plan: &ResolvedPlan,
) -> Result<LoadedLeague, String> {
    if plan.status != PlanStatus::Ready {
        return Err(format_plan_failure(plan));
    }
    let pack_name = plan
        .root
        .as_ref()
        .and_then(|id| catalog.get(id))
        .map_or_else(
            || "Audible League".to_owned(),
            |p| p.pack.manifest.name.clone(),
        );
    let pack_paths: Vec<PathBuf> = plan
        .load_order
        .iter()
        .filter_map(|id| {
            catalog.get(id).map(|found| {
                found
                    .path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from(&found.label))
            })
        })
        .collect();
    let mounted = mount::load_plan(catalog, plan, &LoadOptions::default())
        .map_err(|err| err.render(catalog.sources()))?;
    let league = mounted_to_league_data(&mounted, pack_name)?;
    let save_plan = saves::save_plan(&mounted.content, &PRESENTATION);
    let stack_fingerprint = mounted
        .content
        .stack_fingerprint()
        .map_err(|err| format!("failed to fingerprint mounted pack stack: {err}"))?;
    Ok(LoadedLeague {
        league,
        content: mounted.content,
        pack_paths,
        save_plan,
        stack_fingerprint,
    })
}

/// Mounts `pack_paths` in load order (root first, overlays after) via
/// [`PackCatalog`] and `audible-schema` and converts the validated league into
/// [`LoadedLeague`].
///
/// # Errors
///
/// Returns a human-readable diagnostic string if any pack fails to open,
/// plan resolution fails, validation fails, or fingerprinting fails.
pub fn load_pack_stack(pack_paths: &[PathBuf]) -> Result<LoadedLeague, String> {
    if pack_paths.is_empty() {
        return Err("no content packs specified".to_owned());
    }
    let mut catalog = PackCatalog::<AudibleExt>::open_dirs(pack_paths)
        .map_err(|(path, err)| format!("{}: {err}", path.display()))?;
    let plan = catalog.plan_in_order(&[]);
    load_catalog_plan(&mut catalog, &plan)
}

/// Converts a mounted [`Mounted`] pack into dependency-free [`LeagueData`].
///
/// # Errors
///
/// Returns a diagnostic if an optional `retail/presentation.json` is present
/// in `mounted.content` but cannot be read or decoded cleanly.
pub fn mounted_to_league_data(mounted: &Mounted, pack_name: String) -> Result<LeagueData, String> {
    let mut data = league_to_data(&mounted.league, mounted.chr.clone(), pack_name);
    if let Some(retail) = load_retail_presentation(&mounted.content)? {
        for (idx, team) in data.teams.iter_mut().enumerate() {
            if let Some(abbr) = retail.team_abbrs.get(idx)
                && !abbr.is_empty()
            {
                team.code = abbr.clone();
            }
            let city = retail
                .team_cities
                .get(idx)
                .map_or("", String::as_str)
                .trim();
            let mascot = retail
                .team_mascots
                .get(idx)
                .map_or("", String::as_str)
                .trim();
            if !city.is_empty() && !mascot.is_empty() {
                team.name = format!("{city} {mascot}");
            } else if !mascot.is_empty() {
                team.name = mascot.to_owned();
            }
        }
        data.retail = Some(retail);
    }
    Ok(data)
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
            let run_carrier_actor = if is_pass {
                0
            } else {
                infer_run_carrier_actor(&opt.name)
            };
            plays.push(PlayMenuEntry {
                name: opt.name.clone(),
                formation: opt.formation,
                is_pass,
                run_carrier_actor,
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
        retail: None,
    }
}

#[derive(Deserialize)]
struct RetailPalettesJson {
    title_bg: Vec<u8>,
    menu_bg: Vec<u8>,
    menu_sp: Vec<u8>,
    team_select_bg: Vec<u8>,
    team_select_sp: Vec<u8>,
    coin_toss_bg: Vec<u8>,
    field_bg: Vec<u8>,
    playbook_bg: Vec<u8>,
    playbook_sp: Vec<u8>,
}

#[derive(Deserialize)]
struct RetailHelmetJson {
    tiles: [u8; 4],
    bg_pal: u8,
    overlays: Vec<[u8; 4]>,
}

#[derive(Deserialize)]
struct RetailBlock4x4Json {
    tiles: Vec<u8>,
    attr: u8,
}

#[derive(Deserialize)]
struct RetailNsfTracksJson {
    title: u8,
    menu: u8,
    play_call: u8,
    on_field: u8,
    touchdown: u8,
    turnover: u8,
    halftime: u8,
    post_game: u8,
}

#[derive(Deserialize)]
struct RetailPresentationJson {
    team_abbrs: Vec<String>,
    team_cities: Vec<String>,
    team_mascots: Vec<String>,
    big_font_top: Vec<u8>,
    big_font_bot: Vec<u8>,
    palettes: RetailPalettesJson,
    menu_shield_oam: Vec<[u8; 2]>,
    team_helmets: Vec<RetailHelmetJson>,
    title_start_bytes: Vec<u8>,
    title_copyright: String,
    title_licensee: String,
    title_licensed_by: String,
    #[serde(default)]
    title_logo_blocks: Vec<RetailBlock4x4Json>,
    menu_brand: String,
    menu_subtitle: String,
    menu_header_attrs: Vec<u8>,
    menu_box_header: String,
    main_menu_rows: Vec<String>,
    preseason_modes: Vec<String>,
    team_select_left: String,
    team_select_right: String,
    conf1_banner: Vec<u8>,
    conf2_banner: Vec<u8>,
    stadium_blocks: Vec<RetailBlock4x4Json>,
    midfield_50_blocks: Vec<RetailBlock4x4Json>,
    nsf_tracks: RetailNsfTracksJson,
}

fn infer_run_carrier_actor(play_name: &str) -> u8 {
    let n = play_name.trim();
    if n.contains("QB RUN") || n.contains("QBSNEAK") || n.contains("SHOTGUN SWEEP") {
        0 // QB1
    } else if n.contains("WR REVERSE L") {
        4 // WR2
    } else if n.contains("WR REVERSE") || n.contains("REVERSE PITCH") {
        3 // WR1
    } else if n.contains("TOSS SWEEP")
        || n.contains("CROSS")
        || n.contains("SLOT OFFTACKLE")
        || n.contains("PITCH L OPEN")
        || n.contains("PRO T DIVE")
        || n.contains("FB POWER DIVE")
        || n.contains("SHOTGUN C DRAW")
    {
        2 // RB2
    } else {
        1 // RB1
    }
}

fn to_arr<const N: usize>(field: &str, v: &[u8]) -> Result<[u8; N], String> {
    v.try_into().map_err(|_| {
        format!(
            "retail/presentation.json: expected {N} bytes for `{field}`, found {}",
            v.len()
        )
    })
}

fn load_retail_presentation(content: &Content) -> Result<Option<RetailPresentation>, String> {
    let rel = RelPath::parse("retail/presentation.json")
        .map_err(|err| format!("invalid retail presentation path: {err:?}"))?;
    let Some(asset) = content.asset(&rel) else {
        return Ok(None);
    };
    let bytes = asset
        .read()
        .map_err(|err| format!("failed to read retail/presentation.json: {err}"))?;
    let raw: RetailPresentationJson = serde_json::from_slice(&bytes)
        .map_err(|err| format!("failed to parse retail/presentation.json: {err}"))?;

    let palettes = RetailPalettes {
        title_bg: to_arr("palettes.title_bg", &raw.palettes.title_bg)?,
        menu_bg: to_arr("palettes.menu_bg", &raw.palettes.menu_bg)?,
        menu_sp: to_arr("palettes.menu_sp", &raw.palettes.menu_sp)?,
        team_select_bg: to_arr("palettes.team_select_bg", &raw.palettes.team_select_bg)?,
        team_select_sp: to_arr("palettes.team_select_sp", &raw.palettes.team_select_sp)?,
        coin_toss_bg: to_arr("palettes.coin_toss_bg", &raw.palettes.coin_toss_bg)?,
        field_bg: to_arr("palettes.field_bg", &raw.palettes.field_bg)?,
        playbook_bg: to_arr("palettes.playbook_bg", &raw.palettes.playbook_bg)?,
        playbook_sp: to_arr("palettes.playbook_sp", &raw.palettes.playbook_sp)?,
    };

    let team_helmets: Vec<RetailHelmet> = raw
        .team_helmets
        .into_iter()
        .map(|h| RetailHelmet {
            tiles: h.tiles,
            bg_pal: h.bg_pal,
            overlays: h.overlays,
        })
        .collect();
    if team_helmets.len() != 28 {
        return Err(format!(
            "retail/presentation.json: expected 28 `team_helmets`, found {}",
            team_helmets.len()
        ));
    }
    if raw.team_abbrs.len() < 28 || raw.team_cities.len() < 28 || raw.team_mascots.len() < 28 {
        return Err(
            "retail/presentation.json: expected at least 28 team_abbrs, team_cities, and team_mascots"
                .to_owned(),
        );
    }

    let mut title_logo_blocks = Vec::with_capacity(raw.title_logo_blocks.len());
    for blk in raw.title_logo_blocks {
        title_logo_blocks.push(RetailBlock4x4 {
            tiles: to_arr("title_logo_blocks[].tiles", &blk.tiles)?,
            attr: blk.attr,
        });
    }
    if title_logo_blocks.len() != 15 {
        return Err(format!(
            "retail/presentation.json: expected 15 `title_logo_blocks`, found {}",
            title_logo_blocks.len()
        ));
    }

    let mut stadium_blocks = Vec::with_capacity(raw.stadium_blocks.len());
    for blk in raw.stadium_blocks {
        stadium_blocks.push(RetailBlock4x4 {
            tiles: to_arr("stadium_blocks[].tiles", &blk.tiles)?,
            attr: blk.attr,
        });
    }
    if stadium_blocks.len() != 10 {
        return Err(format!(
            "retail/presentation.json: expected 10 `stadium_blocks`, found {}",
            stadium_blocks.len()
        ));
    }

    let mut midfield_50_blocks = Vec::with_capacity(raw.midfield_50_blocks.len());
    for blk in raw.midfield_50_blocks {
        midfield_50_blocks.push(RetailBlock4x4 {
            tiles: to_arr("midfield_50_blocks[].tiles", &blk.tiles)?,
            attr: blk.attr,
        });
    }
    if midfield_50_blocks.len() != 6 {
        return Err(format!(
            "retail/presentation.json: expected 6 `midfield_50_blocks`, found {}",
            midfield_50_blocks.len()
        ));
    }

    Ok(Some(RetailPresentation {
        team_abbrs: raw.team_abbrs,
        team_cities: raw.team_cities,
        team_mascots: raw.team_mascots,
        big_font_top: to_arr("big_font_top", &raw.big_font_top)?,
        big_font_bot: to_arr("big_font_bot", &raw.big_font_bot)?,
        palettes,
        menu_shield_oam: raw.menu_shield_oam,
        team_helmets,
        title_start_bytes: raw.title_start_bytes,
        title_copyright: raw.title_copyright,
        title_licensee: raw.title_licensee,
        title_licensed_by: raw.title_licensed_by,
        title_logo_blocks,
        menu_brand: raw.menu_brand,
        menu_subtitle: raw.menu_subtitle,
        menu_header_attrs: to_arr("menu_header_attrs", &raw.menu_header_attrs)?,
        menu_box_header: raw.menu_box_header,
        main_menu_rows: raw.main_menu_rows,
        preseason_modes: raw.preseason_modes,
        team_select_left: raw.team_select_left,
        team_select_right: raw.team_select_right,
        conf1_banner: raw.conf1_banner,
        conf2_banner: raw.conf2_banner,
        stadium_blocks,
        midfield_50_blocks,
        nsf_tracks: RetailNsfTracks {
            title: raw.nsf_tracks.title,
            menu: raw.nsf_tracks.menu,
            play_call: raw.nsf_tracks.play_call,
            on_field: raw.nsf_tracks.on_field,
            touchdown: raw.nsf_tracks.touchdown,
            turnover: raw.nsf_tracks.turnover,
            halftime: raw.nsf_tracks.halftime,
            post_game: raw.nsf_tracks.post_game,
        },
    }))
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
