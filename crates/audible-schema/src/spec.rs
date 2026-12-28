//! The kit type model ([`PackSpec`]) and placement ([`ContentSpec`]) of
//! every Audible document.
//!
//! Each type mirrors one record in [`crate::model`]; the kit enforces the
//! per-value limits (integer ranges, the rating ladder, string lengths and
//! character sets, closed enums, read-only fields, slot-typed rows) and,
//! after composition, typed references, row counts and the name heap.
//! [`crate::rules`] holds the ones it cannot express.

use crate::model::{self, BaseFormation, OffensePreference};
use crate::position::{PositionClass, SLOTS};
use crate::rating::LADDER;
use crate::rules::{
    CONFERENCES, MAX_GAMES_PER_WEEK, MENU_OPTIONS, MENU_SLOTS, NAME_HEAP_BYTES, TEAM_COUNT, WEEKS,
};
use kit_pack::content::ContentSpec;
use kit_pack::key::KeyTy;
use kit_pack::num::FloatPolicy;
use kit_pack::ty::{
    Budget, BudgetPart, Charset, DocSpec, Encoding, Extras, FieldDef, Layout, Order, PackSpec,
    Rows, SlotClass, StructTy, TableSpec, Ty,
};
use std::collections::BTreeMap;
use std::ops::RangeInclusive;

/// Named table of team records (the target of team references).
pub const TEAMS_TABLE: &str = "teams";
/// Named table of offensive scripts.
pub const OFFENSE_SCRIPTS: &str = "offense_scripts";
/// Named table of defensive reaction scripts.
pub const DEFENSE_SCRIPTS: &str = "defense_scripts";
/// Open-family document spec name for optional `kit-expr` gameplay rules.
pub const RULES_DOC: &str = "rules";
/// Pack directory holding optional `kit-expr` gameplay rule files (`rules/*.json`).
pub const RULES_DIR: &str = "rules";
/// Open-family presentation document spec name for optional `kit-ui` themes.
pub const THEME_DOC: &str = "theme";
/// Pack directory holding optional presentation theme files (`themes/*.json`).
pub const THEME_DIR: &str = "themes";
/// Open-family presentation document spec name for optional `kit-ui` audio cues.
pub const AUDIO_CUES_DOC: &str = "audio_cues";
/// Pack directory holding optional logical audio cue tables (`audio_cues/*.json`).
pub const AUDIO_CUES_DIR: &str = "audio_cues";

/// Longest first or last name field (the joint limit is a rule).
pub const NAME_MAX_CHARS: u32 = 16;
/// Menu play name width.
pub const PLAY_NAME_CHARS: u32 = 15;
/// Highest face id.
pub const MAX_FACE: i64 = 0xD4;
/// Formation ids a menu play may use.
pub const FORMATIONS: (i64, i64) = (0x04, 0x15);

/// A first name's characters: lowercase, so letter case marks where the
/// last name starts (the cartridge stores both as one string).
#[must_use]
pub fn first_name_charset() -> Charset {
    Charset::range('a'..='z').with_chars(" .")
}

/// A last name's characters (that it starts with a capital is a rule).
#[must_use]
pub fn last_name_charset() -> Charset {
    Charset::range('A'..='Z').with_chars(" .")
}

/// A menu play name's characters.
#[must_use]
pub fn play_name_charset() -> Charset {
    Charset::ranges(['A'..='Z', '0'..='9']).with_chars(" ;")
}

fn text(max_chars: u32, charset: Charset) -> Ty {
    Ty::Str {
        max_chars,
        charset: Some(charset),
    }
}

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

/// A dense keyed-array table holding `count` rows once composed.
fn table(
    name: Option<&str>,
    digits: u8,
    rows: Rows,
    grow: bool,
    count: RangeInclusive<usize>,
) -> Ty {
    let bound = |n: usize| u32::try_from(n).expect("small counts");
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
        min_rows: bound(*count.start()),
        max_rows: Some(bound(*count.end())),
    }))
}

/// A fixed-length positional array (patched entry by entry).
fn fixed(len: usize, item: Ty) -> Ty {
    let digits = if len <= 10 { 1 } else { 2 };
    table(None, digits, Rows::Uniform(item), false, len..=len)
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
            req(text(NAME_MAX_CHARS, first_name_charset())),
        ),
        ("last_name", req(text(NAME_MAX_CHARS, last_name_charset()))),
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
    table(None, 2, Rows::BySlot(classes), false, SLOTS..=SLOTS)
}

fn plays() -> Ty {
    let call = strukt(vec![
        ("offense", req(script_ref(OFFENSE_SCRIPTS))),
        ("defense", req(script_ref(DEFENSE_SCRIPTS))),
    ]);
    let play = strukt(vec![
        ("name", req(text(PLAY_NAME_CHARS, play_name_charset()))),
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
            min_rows: 0,
            max_rows: None,
        }))
    };
    strukt(vec![
        ("menu", req(fixed(MENU_SLOTS, fixed(MENU_OPTIONS, play)))),
        (OFFENSE_SCRIPTS, req(pool(OFFENSE_SCRIPTS))),
        (DEFENSE_SCRIPTS, req(pool(DEFENSE_SCRIPTS))),
    ])
}

fn doc(root: Ty) -> DocSpec {
    DocSpec {
        root,
        floats: FloatPolicy::Disallow,
        layout: Layout::File,
        extras: Extras::Refuse,
    }
}

fn rules_doc() -> Ty {
    let expr_str = || Ty::Str {
        max_chars: 16_384,
        charset: None,
    };
    let formula_row = strukt(vec![("expr", req(expr_str()))]);
    let formulas = Ty::Table(Box::new(TableSpec {
        name: None,
        key: KeyTy::str(64),
        encoding: Encoding::MapObject,
        rows: Rows::Uniform(formula_row),
        add: true,
        delete: true,
        min_rows: 0,
        max_rows: Some(64),
    }));
    let rule_entry = strukt(vec![
        (
            "id",
            FieldDef::opt(Ty::Str {
                max_chars: 64,
                charset: None,
            }),
        ),
        ("priority", req(int(-10_000, 10_000))),
        ("when", FieldDef::opt(expr_str())),
        ("value", req(expr_str())),
    ]);
    let rule_tables = Ty::Table(Box::new(TableSpec {
        name: None,
        key: KeyTy::str(64),
        encoding: Encoding::MapObject,
        rows: Rows::Uniform(Ty::List {
            item: Box::new(rule_entry),
            max_items: 64,
        }),
        add: true,
        delete: true,
        min_rows: 0,
        max_rows: Some(16),
    }));
    let hook_row = strukt(vec![
        (
            "hook",
            req(Ty::Enum(vec![
                "match.on_play_end".to_owned(),
                "match.on_play_start".to_owned(),
                "match.on_score".to_owned(),
                "match.on_snap".to_owned(),
            ])),
        ),
        (
            "phase",
            req(Ty::Enum(vec![
                "after".to_owned(),
                "before".to_owned(),
                "observe".to_owned(),
                "register".to_owned(),
                "replace".to_owned(),
            ])),
        ),
        ("priority", FieldDef::opt(int(-10_000, 10_000))),
        ("when", FieldDef::opt(expr_str())),
        (
            "command",
            req(Ty::Enum(vec![
                "award_bonus_points".to_owned(),
                "emit_banner".to_owned(),
                "none".to_owned(),
                "play_sfx".to_owned(),
                "set_flag".to_owned(),
                "set_var".to_owned(),
            ])),
        ),
        (
            "key",
            FieldDef::opt(Ty::Str {
                max_chars: 128,
                charset: None,
            }),
        ),
        ("flag", FieldDef::opt(Ty::Bool)),
        ("value", FieldDef::opt(int(-1_000_000, 1_000_000))),
        (
            "title",
            FieldDef::opt(Ty::Str {
                max_chars: 64,
                charset: None,
            }),
        ),
        (
            "detail",
            FieldDef::opt(Ty::Str {
                max_chars: 64,
                charset: None,
            }),
        ),
        ("ticks", FieldDef::opt(int(1, 600))),
        (
            "sfx",
            FieldDef::opt(Ty::Str {
                max_chars: 32,
                charset: None,
            }),
        ),
        (
            "side",
            FieldDef::opt(Ty::Enum(vec!["away".to_owned(), "home".to_owned()])),
        ),
        ("points", FieldDef::opt(int(0, 100))),
    ]);
    let hooks = Ty::Table(Box::new(TableSpec {
        name: None,
        key: KeyTy::str(64),
        encoding: Encoding::MapObject,
        rows: Rows::Uniform(hook_row),
        add: true,
        delete: true,
        min_rows: 0,
        max_rows: Some(32),
    }));
    let script_step = strukt(vec![
        (
            "op",
            req(Ty::Enum(vec![
                "award_bonus_points".to_owned(),
                "emit_banner".to_owned(),
                "play_sfx".to_owned(),
                "wait_signal".to_owned(),
                "wait_ticks".to_owned(),
                "write_flag".to_owned(),
                "write_var".to_owned(),
            ])),
        ),
        (
            "signal",
            FieldDef::opt(Ty::Str {
                max_chars: 64,
                charset: None,
            }),
        ),
        ("ticks", FieldDef::opt(int(1, 600))),
        (
            "key",
            FieldDef::opt(Ty::Str {
                max_chars: 128,
                charset: None,
            }),
        ),
        ("flag", FieldDef::opt(Ty::Bool)),
        ("value", FieldDef::opt(int(-1_000_000, 1_000_000))),
        (
            "title",
            FieldDef::opt(Ty::Str {
                max_chars: 64,
                charset: None,
            }),
        ),
        (
            "detail",
            FieldDef::opt(Ty::Str {
                max_chars: 64,
                charset: None,
            }),
        ),
        (
            "sfx",
            FieldDef::opt(Ty::Str {
                max_chars: 32,
                charset: None,
            }),
        ),
        (
            "side",
            FieldDef::opt(Ty::Enum(vec!["away".to_owned(), "home".to_owned()])),
        ),
        ("points", FieldDef::opt(int(0, 100))),
    ]);
    let script_row = strukt(vec![(
        "steps",
        req(Ty::List {
            item: Box::new(script_step),
            max_items: 32,
        }),
    )]);
    let scripts = Ty::Table(Box::new(TableSpec {
        name: None,
        key: KeyTy::str(64),
        encoding: Encoding::MapObject,
        rows: Rows::Uniform(script_row),
        add: true,
        delete: true,
        min_rows: 0,
        max_rows: Some(16),
    }));
    let wasm_provider_row = strukt(vec![
        (
            "module",
            req(Ty::Str {
                max_chars: 128,
                charset: None,
            }),
        ),
        (
            "export",
            FieldDef::opt(Ty::Str {
                max_chars: 64,
                charset: None,
            }),
        ),
        ("max_fuel", FieldDef::opt(int(100, 1_000_000))),
    ]);
    let wasm_providers = Ty::Table(Box::new(TableSpec {
        name: None,
        key: KeyTy::str(64),
        encoding: Encoding::MapObject,
        rows: Rows::Uniform(wasm_provider_row),
        add: true,
        delete: true,
        min_rows: 0,
        max_rows: Some(8),
    }));
    strukt(vec![
        ("formulas", FieldDef::opt(formulas)),
        ("rule_tables", FieldDef::opt(rule_tables)),
        ("hooks", FieldDef::opt(hooks)),
        ("scripts", FieldDef::opt(scripts)),
        ("wasm_providers", FieldDef::opt(wasm_providers)),
    ])
}

fn theme_doc() -> Ty {
    let map_table = |row: Ty, max_rows: u32| {
        Ty::Table(Box::new(TableSpec {
            name: None,
            key: KeyTy::str(64),
            encoding: Encoding::MapObject,
            rows: Rows::Uniform(row),
            add: true,
            delete: true,
            min_rows: 0,
            max_rows: Some(max_rows),
        }))
    };
    let colors = map_table(
        Ty::Str {
            max_chars: 9,
            charset: None,
        },
        256,
    );
    let spacing = map_table(int(0, 1024), 128);
    let borders = map_table(int(0, 1024), 64);
    let fonts = map_table(
        Ty::Str {
            max_chars: 256,
            charset: None,
        },
        32,
    );
    strukt(vec![
        ("colors", FieldDef::opt(colors)),
        ("spacing", FieldDef::opt(spacing)),
        ("borders", FieldDef::opt(borders)),
        ("fonts", FieldDef::opt(fonts)),
    ])
}

fn audio_cues_doc() -> Ty {
    let cue_row = strukt(vec![
        (
            "bus",
            req(Ty::Enum(vec![
                "ambient".to_owned(),
                "music".to_owned(),
                "sfx".to_owned(),
                "ui".to_owned(),
                "voice".to_owned(),
            ])),
        ),
        (
            "asset_stem",
            req(Ty::Str {
                max_chars: 256,
                charset: None,
            }),
        ),
        ("volume_pct", FieldDef::opt(int(0, 200))),
        ("pitch_cents", FieldDef::opt(int(-1200, 1200))),
        ("looping", FieldDef::opt(Ty::Bool)),
        (
            "fallback_stem",
            FieldDef::opt(Ty::Str {
                max_chars: 256,
                charset: None,
            }),
        ),
    ]);
    let cues = Ty::Table(Box::new(TableSpec {
        name: None,
        key: KeyTy::str(64),
        encoding: Encoding::MapObject,
        rows: Rows::Uniform(cue_row),
        add: true,
        delete: true,
        min_rows: 0,
        max_rows: Some(1024),
    }));
    strukt(vec![("cues", FieldDef::opt(cues))])
}

/// The type model of every document.
#[must_use]
pub fn pack_spec() -> PackSpec {
    let teams = TEAM_COUNT..=TEAM_COUNT;
    let rosters = table(
        Some("rosters"),
        2,
        Rows::Uniform(roster()),
        false,
        teams.clone(),
    );
    let playbooks = table(
        Some("playbooks"),
        2,
        Rows::Uniform(fixed(MENU_SLOTS, int(0, 7))),
        false,
        teams.clone(),
    );
    let teams = table(Some(TEAMS_TABLE), 2, Rows::Uniform(team()), false, teams);
    let pick = strukt(vec![("team", req(team_ref())), ("slot", req(int(0, 29)))]);
    let all_stars = table(
        None,
        1,
        Rows::Uniform(fixed(SLOTS, pick)),
        false,
        CONFERENCES..=CONFERENCES,
    );
    let game = strukt(vec![("away", req(team_ref())), ("home", req(team_ref()))]);
    let week = table(None, 2, Rows::Uniform(game), true, 0..=MAX_GAMES_PER_WEEK);
    let schedule = table(None, 2, Rows::Uniform(week), false, WEEKS..=WEEKS);
    let season = strukt(vec![
        ("year", req(int(0, 9999))),
        ("quarter_length", req(byte())),
        ("clock_rate", req(byte())),
        ("computer_boost", req(fixed(WEEKS, fixed(5, byte())))),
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
    let mut doc_map: BTreeMap<String, DocSpec> = docs
        .into_iter()
        .map(|(file, root)| (model::doc_name(file).to_owned(), doc(root)))
        .collect();
    doc_map.insert(RULES_DOC.to_owned(), doc(rules_doc()));
    doc_map.insert(THEME_DOC.to_owned(), doc(theme_doc()));
    doc_map.insert(AUDIO_CUES_DOC.to_owned(), doc(audio_cues_doc()));
    PackSpec {
        docs: doc_map,
        // A jersey byte precedes the two concatenated names. Both fields
        // are required, so charge it once even when the first is empty.
        budgets: vec![Budget {
            name: "player names".into(),
            max_bytes: NAME_HEAP_BYTES as u64,
            parts: vec![
                BudgetPart::field("rosters", "first_name", 1),
                BudgetPart::field("rosters", "last_name", 0),
            ],
        }],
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
        .each_file(RULES_DOC, RULES_DIR, "json")
        .open_family(RULES_DOC)
        .each_file(THEME_DOC, THEME_DIR, "json")
        .open_family(THEME_DOC)
        .presentation_only(THEME_DOC)
        .each_file(AUDIO_CUES_DOC, AUDIO_CUES_DIR, "json")
        .open_family(AUDIO_CUES_DOC)
        .presentation_only(AUDIO_CUES_DOC)
        .build()
        .expect("the Audible content spec is valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_content_spec_builds() {
        let spec = content_spec();
        assert_eq!(spec.docs().len(), model::FILES.len() + 3);
        assert!(
            spec.docs()
                .values()
                .all(|doc| doc.load == kit_pack::Load::Eager)
        );
        assert!(spec.is_open(RULES_DOC));
        assert!(!spec.docs()[RULES_DOC].presentation);
        assert!(spec.is_open(THEME_DOC));
        assert!(spec.docs()[THEME_DOC].presentation);
        assert!(spec.is_open(AUDIO_CUES_DOC));
        assert!(spec.docs()[AUDIO_CUES_DOC].presentation);
    }

    #[test]
    fn name_charsets_keep_the_case_split() {
        let (first, last, play) = (
            first_name_charset(),
            last_name_charset(),
            play_name_charset(),
        );
        assert_eq!(first.first_outside("j. r. ada"), None);
        assert_eq!(first.first_outside("Ada"), Some('A'), "capital in first");
        assert_eq!(last.first_outside("OX QUILL."), None);
        assert_eq!(last.first_outside("Quill"), Some('u'), "lowercase in last");
        assert_eq!(last.first_outside("QU-ILL"), Some('-'));
        assert_eq!(play.first_outside("SLOT 3;X"), None);
        assert_eq!(play.first_outside("slot"), Some('s'));
        assert_eq!(play.first_outside("SLOT-3"), Some('-'));
    }
}
