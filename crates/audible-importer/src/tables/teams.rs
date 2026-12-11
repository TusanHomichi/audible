//! Team records: offense preference, returners, uniforms and colors.
//! (The base formation is code: [`super::formation`]; the defensive sim
//! nibbles live in the team's simulation block: [`super::roster`].)

use super::roster::TeamSim;
use crate::error::{LayoutError, Problem, Reader, Writer};
use crate::layout::{
    CONFERENCE_CHAMP, CUTSCENE_UNIFORMS, DIVISION_CHAMP, OFFENSE_PREFERENCE, RETURNERS, UNIFORMS,
};
use audible_schema::model::{
    BaseFormation, CutsceneUniform, Kit, OffensePreference, Team, Uniform,
};
use audible_schema::position::MAX_RETURNER_SLOT;
use audible_schema::rules::TEAM_COUNT;

const PALETTE_MAX: u8 = 0x3F;
const UNIFORM: usize = 10;
const CUTSCENE: usize = 8;
const DIVISION: usize = 5;
const CONFERENCE: usize = 4;

fn palette<const N: usize>(r: &Reader<'_>, at: usize) -> Result<[u8; N], LayoutError> {
    let mut out = [0; N];
    for (i, v) in out.iter_mut().enumerate() {
        *v = r.capped(at + i, PALETTE_MAX)?;
    }
    Ok(out)
}

fn kit(r: &Reader<'_>, at: usize) -> Result<Kit, LayoutError> {
    let [pants, skin, jersey] = palette::<3>(r, at)?;
    Ok(Kit {
        pants,
        skin,
        jersey,
    })
}

fn raw<const N: usize>(r: &Reader<'_>, at: usize) -> Result<[u8; N], LayoutError> {
    let mut out = [0; N];
    out.copy_from_slice(r.bytes(at, N)?);
    Ok(out)
}

/// Decodes every team record.
pub(crate) fn decode(
    prg: &[u8],
    formations: &[BaseFormation],
    sims: &[TeamSim],
) -> Result<Vec<Team>, LayoutError> {
    let pref = Reader::new(prg, "offense preference");
    let ret = Reader::new(prg, "kick and punt returners");
    let colors = Reader::new(prg, "team colors");
    (0..TEAM_COUNT)
        .map(|t| {
            let code = pref.capped(OFFENSE_PREFERENCE + t, 3)?;
            let returners = ret.byte(RETURNERS[0] + t)?;
            for &copy in &RETURNERS[1..] {
                if ret.byte(copy + t)? != returners {
                    return Err(ret.fail(
                        copy + t,
                        Problem::SitesDisagree {
                            other: crate::layout::file_of(RETURNERS[0] + t),
                        },
                    ));
                }
            }
            let u = UNIFORMS + UNIFORM * t;
            let c = CUTSCENE_UNIFORMS + CUTSCENE * t;
            Ok(Team {
                offense_preference: OffensePreference::from_code(code).expect("capped at 3"),
                base_formation: formations[t],
                kick_returner: returners >> 4,
                punt_returner: returners & 0x0F,
                sim_rush_defense: sims[t].rush_defense,
                sim_pass_defense: sims[t].pass_defense,
                uniform: Uniform {
                    home: kit(&colors, u)?,
                    away: kit(&colors, u + 3)?,
                    extra: raw(&colors, u + 6)?,
                },
                cutscene_uniform: CutsceneUniform {
                    colors: palette(&colors, c)?,
                    extra: raw(&colors, c + 4)?,
                },
                division_champ_colors: palette(&colors, DIVISION_CHAMP + DIVISION * t)?,
                conference_champ_colors: palette(&colors, CONFERENCE_CHAMP + CONFERENCE * t)?,
            })
        })
        .collect()
}

fn put_palette(w: &mut Writer<'_>, at: usize, values: &[u8]) -> Result<(), LayoutError> {
    for (i, v) in values.iter().enumerate() {
        w.check(at + i, (*v).into(), PALETTE_MAX.into())?;
    }
    w.put(at, values)
}

/// Writes every team record (and returns the defensive sim nibbles the
/// roster encoder stores in each team's simulation block).
pub(crate) fn encode(prg: &mut [u8], teams: &[Team]) -> Result<Vec<TeamSim>, LayoutError> {
    let mut w = Writer::new(prg, "team records");
    if teams.len() != TEAM_COUNT {
        return Err(w.fail(
            OFFENSE_PREFERENCE,
            Problem::NotEncodable {
                reason: format!("{TEAM_COUNT} teams expected"),
            },
        ));
    }
    let mut sims = Vec::with_capacity(TEAM_COUNT);
    for (t, team) in teams.iter().enumerate() {
        w.put(OFFENSE_PREFERENCE + t, &[team.offense_preference.code()])?;
        let kr = w.check(
            RETURNERS[0] + t,
            team.kick_returner.into(),
            MAX_RETURNER_SLOT.into(),
        )?;
        let pr = w.check(
            RETURNERS[0] + t,
            team.punt_returner.into(),
            MAX_RETURNER_SLOT.into(),
        )?;
        for site in RETURNERS {
            w.put(site + t, &[kr << 4 | pr])?;
        }
        let u = UNIFORMS + UNIFORM * t;
        let (home, away) = (team.uniform.home, team.uniform.away);
        put_palette(
            &mut w,
            u,
            &[
                home.pants,
                home.skin,
                home.jersey,
                away.pants,
                away.skin,
                away.jersey,
            ],
        )?;
        w.put(u + 6, &team.uniform.extra)?;
        let c = CUTSCENE_UNIFORMS + CUTSCENE * t;
        put_palette(&mut w, c, &team.cutscene_uniform.colors)?;
        w.put(c + 4, &team.cutscene_uniform.extra)?;
        put_palette(
            &mut w,
            DIVISION_CHAMP + DIVISION * t,
            &team.division_champ_colors,
        )?;
        put_palette(
            &mut w,
            CONFERENCE_CHAMP + CONFERENCE * t,
            &team.conference_champ_colors,
        )?;
        sims.push(TeamSim {
            rush_defense: team.sim_rush_defense,
            pass_defense: team.sim_pass_defense,
        });
    }
    Ok(sims)
}
