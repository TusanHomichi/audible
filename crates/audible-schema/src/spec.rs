//! The kit type model ([`PackSpec`]) and placement ([`ContentSpec`]) of
//! every Audible document.
//!
//! Each type mirrors one record in [`crate::model`]; the kit enforces the
//! per-value limits (integer ranges, the rating ladder, string lengths,
//! closed enums, read-only fields, slot-typed rows, typed references
//! checked after every pack applies), and [`crate::rules`] the ones it
//! cannot express.

use crate::model::{self, BaseFormation, OffensePreference};
use crate::position::PositionClass;
use crate::rating::LADDER;
use kit_pack::content::ContentSpec;
use kit_pack::key::KeyTy;
use kit_pack::num::FloatPolicy;
use kit_pack::ty::{
    DocSpec, Encoding, FieldDef, Layout, Order, PackSpec, Rows, SlotClass, StructTy, TableSpec, Ty,
};
use std::collections::BTreeMap;

/// Named table of team records (the target of team references).
pub const TEAMS_TABLE: &str = "teams";
/// Named table of offensive scripts.
pub const OFFENSE_SCRIPTS: &str = "offense_scripts";
/// Named table of defensive reaction scripts.
pub const DEFENSE_SCRIPTS: &str = "defense_scripts";

/// Longest first or last name field (the joint limit is a rule).
pub const NAME_MAX_CHARS: u32 = 16;
/// Menu play name width.
pub const PLAY_NAME_CHARS: u32 = 15;
/// Highest face id.
pub const MAX_FACE: i64 = 0xD4;
/// Formation ids a menu play may use.
pub const FORMATIONS: (i64, i64) = (0x04, 0x15);

fn int(min: i64, max: i64) -> Ty {
    Ty::Int { min, max }
}

fn byte() -> Ty {
    int(0, 255)
}

fn nibble() -> Ty {
    int(0, 15)
}

fn palette() -> Ty {
    int(0, 0x3F)
}

fn rating() -> Ty {
    Ty::Ladder(LADDER.iter().map(|v| i64::from(*v)).collect())
}

fn closed<T: serde::Serialize>(values: &[T]) -> Ty {
    let mut names: Vec<String> = values
        .iter()
        .map(|v| match serde_json::to_value(v) {
            Ok(serde_json::Value::String(s)) => s,
            _ => unreachable!("closed sets are unit enums"),
        })
        .collect();
    names.sort();
    Ty::Enum(names)
}

fn strukt(fields: Vec<(&str, FieldDef)>) -> Ty {
    Ty::Struct(StructTy::of(fields))
}

fn req(ty: Ty) -> FieldDef {
    FieldDef::req(ty)
}

fn table(name: Option<&str>, digits: u8, rows: Rows, grow: bool) -> Ty {
    Ty::Table(Box::new(TableSpec {
        name: name.map(str::to_owned),
        key: KeyTy::int(digits),
        encoding: Encoding::KeyedArray {
            key_fields: Vec::new(),
            order: Order::Dense,
        },
        rows,
        add: grow,
        delete: grow,
    }))
}

/// A fixed-length positional array (patched entry by entry).
fn fixed(len: usize, item: Ty) -> Ty {
    let digits = if len <= 10 { 1 } else { 2 };
    table(None, digits, Rows::Uniform(item), false)
}

fn team_ref() -> Ty {
    Ty::Ref {
        table: TEAMS_TABLE.into(),
        key: KeyTy::int(2),
    }
}

fn script_ref(pool: &str) -> Ty {
    Ty::Ref {
        table: pool.into(),
        key: KeyTy::int(3),
    }
}

fn kit() -> Ty {
    strukt(vec![
        ("pants", req(palette())),
        ("skin", req(palette())),
        ("jersey", req(palette())),
    ])
}

fn team() -> Ty {
    strukt(vec![
        ("offense_preference", req(closed(&OffensePreference::ALL))),
        (
            "base_formation",
            req(closed(&BaseFormation::ALL)).read_only(),
        ),
        ("kick_returner", req(int(0, 15))),
        ("punt_returner", req(int(0, 15))),
        ("sim_rush_defense", req(nibble())),
        ("sim_pass_defense", req(nibble())),
        (
            "uniform",
            req(strukt(vec![
                ("home", req(kit())),
                ("away", req(kit())),
                ("extra", req(fixed(4, byte())).read_only()),
            ])),
        ),
        (
            "cutscene_uniform",
            req(strukt(vec![
                ("colors", req(fixed(4, palette()))),
                ("extra", req(fixed(4, byte())).read_only()),
            ])),
        ),
        ("division_champ_colors", req(fixed(5, palette()))),
        ("conference_champ_colors", req(fixed(4, palette()))),
    ])
}

fn player(class: PositionClass) -> Ty {
    let mut fields = vec![
        (
            "first_name",
            req(Ty::Str {
                max_chars: NAME_MAX_CHARS,
            }),
        ),
        (
            "last_name",
            req(Ty::Str {
                max_chars: NAME_MAX_CHARS,
            }),
        ),
        ("jersey", req(int(0, 99))),
        ("face", req(int(0, MAX_FACE))),
        ("rush_speed", req(rating())),
        ("rushing_power", req(rating())),
        ("max_speed", req(rating())),
        ("hitting_power", req(rating())),
    ];
    let extra: Vec<(&str, Ty)> = match class {
        PositionClass::Quarterback => vec![
            ("pass_speed", rating()),
            ("pass_control", rating()),
            ("pass_accuracy", rating()),
            ("avoid_pass_block", rating()),
            ("sim_rushing", nibble()),
            ("sim_passing", nibble()),
            ("sim_pocket", byte()),
        ],
        PositionClass::Skill => vec![
            ("ball_control", rating()),
            ("receiving", rating()),
            ("sim_rushing", nibble()),
            ("sim_catching", nibble()),
            ("sim_yards_per_catch", nibble()),
            ("sim_targets", nibble()),
        ],
        PositionClass::Lineman => Vec::new(),
        PositionClass::Defender => vec![
            ("pass_interceptions", rating()),
            ("quickness", rating()),
            ("sim_pass_rush", byte()),
            ("sim_coverage", byte()),
        ],
        PositionClass::Kicker => vec![
            ("kicking_ability", rating()),
            ("avoid_kick_block", rating()),
            ("sim_kicking", nibble()),
        ],
    };
    fields.extend(extra.into_iter().map(|(n, t)| (n, req(t))));
    strukt(fields)
}

fn roster() -> Ty {
    let classes = PositionClass::RANGES
        .iter()
        .map(|(class, first, last)| SlotClass {
            first: i64::try_from(*first).expect("slot"),
            last: i64::try_from(*last).expect("slot"),
            row: player(*class),
        })
        .collect();
    table(None, 2, Rows::BySlot(classes), false)
}

fn plays() -> Ty {
    let call = strukt(vec![
        ("offense", req(script_ref(OFFENSE_SCRIPTS))),
        ("defense", req(script_ref(DEFENSE_SCRIPTS))),
    ]);
    let play = strukt(vec![
        (
            "name",
            req(Ty::Str {
                max_chars: PLAY_NAME_CHARS,
            }),
        ),
        ("formation", req(int(FORMATIONS.0, FORMATIONS.1))),
        ("calls", req(fixed(8, call))),
    ]);
    let pool = |name: &str| {
        let entry = strukt(vec![(
            "cartridge_scripts",
            FieldDef::opt(fixed(11, int(0, 0xFFFF))).read_only(),
        )]);
        Ty::Table(Box::new(TableSpec {
            name: Some(name.to_owned()),
            key: KeyTy::int(3),
            encoding: Encoding::MapObject,
            rows: Rows::Uniform(entry),
            add: false,
            delete: false,
        }))
    };
    strukt(vec![
        ("menu", req(fixed(8, fixed(8, play)))),
        (OFFENSE_SCRIPTS, req(pool(OFFENSE_SCRIPTS))),
        (DEFENSE_SCRIPTS, req(pool(DEFENSE_SCRIPTS))),
    ])
}

fn doc(root: Ty) -> DocSpec {
    DocSpec {
        root,
        floats: FloatPolicy::Disallow,
        layout: Layout::File,
    }
}

/// The type model of every document.
#[must_use]
pub fn pack_spec() -> PackSpec {
    let teams = table(Some(TEAMS_TABLE), 2, Rows::Uniform(team()), false);
    let rosters = table(Some("rosters"), 2, Rows::Uniform(roster()), false);
    let playbooks = table(
        Some("playbooks"),
        2,
        Rows::Uniform(fixed(8, int(0, 7))),
        false,
    );
    let pick = strukt(vec![("team", req(team_ref())), ("slot", req(int(0, 29)))]);
    let all_stars = table(None, 1, Rows::Uniform(fixed(30, pick)), false);
    let game = strukt(vec![("away", req(team_ref())), ("home", req(team_ref()))]);
    let schedule = table(
        None,
        2,
        Rows::Uniform(table(None, 2, Rows::Uniform(game), true)),
        false,
    );
    let season = strukt(vec![
        ("year", req(int(0, 9999))),
        ("quarter_length", req(byte())),
        ("clock_rate", req(byte())),
        ("computer_boost", req(fixed(17, fixed(5, byte())))),
    ]);
    let docs = [
        (model::TEAMS, teams),
        (model::ROSTERS, rosters),
        (model::PLAYBOOKS, playbooks),
        (model::PLAYS, plays()),
        (model::ALL_STARS, all_stars),
        (model::SCHEDULE, schedule),
        (model::SEASON, season),
    ];
    PackSpec {
        docs: docs
            .into_iter()
            .map(|(file, root)| (model::doc_name(file).to_owned(), doc(root)))
            .collect::<BTreeMap<_, _>>(),
        // The joint name heap budget sums two fields of a nested table,
        // which a kit budget cannot express: see `rules`.
        budgets: Vec::new(),
    }
}

/// Where each document lives in a pack: one JSON file each at the pack
/// root, all loaded at mount (references are checked across them).
///
/// # Panics
///
/// Never: the spec is fixed and `the_content_spec_builds` covers it.
#[must_use]
pub fn content_spec() -> ContentSpec {
    model::FILES
        .iter()
        .fold(ContentSpec::builder(pack_spec()), |b, file| {
            b.file(model::doc_name(file), file)
        })
        .build()
        .expect("the Audible content spec is valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_content_spec_builds() {
        let spec = content_spec();
        assert_eq!(spec.docs().len(), model::FILES.len());
    }
}
